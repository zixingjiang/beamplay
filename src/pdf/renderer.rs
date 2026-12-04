use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::thread;

use anyhow::{anyhow, Context, Result};
use crossbeam_channel::{Receiver, Sender};
use pdfium_render::prelude::*;

use crate::pdf::notes::{extract_beamer_notes, extract_page_text_layout};
use crate::state::{NoteBlock, NotesLayout, PageTextLayout};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RenderKind {
    Audience,
    Presenter,
    NotesPage,
    Thumbnail,
}

#[derive(Debug, Clone)]
pub struct RenderRequest {
    pub page: usize,
    pub target_width: u32,
    /// Normalized top-left crop region `[u0, v0, u1, v1]` in `[0..1]`.
    pub crop_uv: [f32; 4],
    pub kind: RenderKind,
    pub high_priority: bool,
    pub generation: u64,
}

#[derive(Debug)]
enum WorkerCommand {
    Render(RenderRequest),
    CancelKind(RenderKind),
    ExtractNotes(NotesLayout),
}

#[derive(Debug)]
pub struct RenderedPage {
    pub page: usize,
    pub kind: RenderKind,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub generation: u64,
}

#[derive(Debug)]
pub enum WorkerOutput {
    Page(RenderedPage),
    PageFailed {
        page: usize,
        kind: RenderKind,
        generation: u64,
    },
    Notes(HashMap<usize, Vec<NoteBlock>>),
    TextLayout {
        page: usize,
        layout: PageTextLayout,
    },
}

pub struct PdfMeta {
    pub page_sizes: Vec<(f32, f32)>,
}

pub struct PdfWorker {
    cmd_tx: Sender<WorkerCommand>,
    out_rx: Receiver<WorkerOutput>,
    /// Tracks `(page, kind) -> latest requested generation` currently queued or rendering.
    in_flight: HashMap<(usize, RenderKind), u64>,
}

impl PdfWorker {
    /// Spawns a dedicated PDFium worker thread, loads the PDF, and returns metadata + worker handle.
    pub fn spawn(
        pdf_path: PathBuf,
        on_ready: impl Fn() + Send + 'static,
    ) -> Result<(Self, PdfMeta)> {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded::<WorkerCommand>();
        let (out_tx, out_rx) = crossbeam_channel::unbounded::<WorkerOutput>();
        let (meta_tx, meta_rx) = crossbeam_channel::bounded::<Result<PdfMeta>>(1);

        thread::Builder::new()
            .name("beamplay-pdfium".to_string())
            .spawn(move || {
                let pdfium = match load_pdfium() {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = meta_tx.send(Err(e));
                        return;
                    }
                };

                let document = match pdfium.load_pdf_from_file(&pdf_path, None) {
                    Ok(d) => d,
                    Err(e) => {
                        let _ = meta_tx.send(Err(anyhow!(
                            "Failed to open PDF {}: {e}",
                            pdf_path.display()
                        )));
                        return;
                    }
                };

                let page_sizes: Vec<(f32, f32)> = document
                    .pages()
                    .iter()
                    .map(|p| (p.width().value, p.height().value))
                    .collect();

                if meta_tx.send(Ok(PdfMeta { page_sizes })).is_err() {
                    return;
                }

                let mut queue: VecDeque<RenderRequest> = VecDeque::new();
                let mut pending_notes: Option<NotesLayout> = None;
                let mut extracted_text_pages: HashSet<usize> = HashSet::new();

                loop {
                    let first = if queue.is_empty() && pending_notes.is_none() {
                        match cmd_rx.recv() {
                            Ok(c) => Some(c),
                            Err(_) => break,
                        }
                    } else {
                        cmd_rx.try_recv().ok()
                    };

                    if let Some(cmd) = first {
                        ingest_command(cmd, &mut queue, &mut pending_notes);
                        while let Ok(c) = cmd_rx.try_recv() {
                            ingest_command(c, &mut queue, &mut pending_notes);
                        }
                    }

                    // Handle fast note extraction right after high-priority current slide if requested
                    if let Some(layout) = pending_notes.take() {
                        let has_high_prio = queue.front().map(|r| r.high_priority).unwrap_or(false);
                        if has_high_prio {
                            pending_notes = Some(layout);
                        } else {
                            let extracted = extract_beamer_notes(&document, layout);
                            let _ = out_tx.send(WorkerOutput::Notes(extracted));
                            on_ready();
                            continue;
                        }
                    }

                    let Some(req) = queue.pop_front() else {
                        continue;
                    };

                    let render_result = document
                        .pages()
                        .get(req.page as u16)
                        .map_err(|e| anyhow!("PDF page {} lookup failed: {e}", req.page))
                        .and_then(|page| render_page_cropped(&page, req.target_width, req.crop_uv));

                    match render_result {
                        Ok((width, height, rgba)) => {
                            let _ = out_tx.send(WorkerOutput::Page(RenderedPage {
                                page: req.page,
                                kind: req.kind,
                                width,
                                height,
                                rgba,
                                generation: req.generation,
                            }));
                            // Extract character layout once per page (<0.5ms) for instant text highlighting
                            if matches!(req.kind, RenderKind::Audience | RenderKind::Presenter)
                                && extracted_text_pages.insert(req.page)
                            {
                                let layout = extract_page_text_layout(&document, req.page);
                                let _ = out_tx.send(WorkerOutput::TextLayout {
                                    page: req.page,
                                    layout,
                                });
                            }
                            on_ready();
                        }
                        Err(e) => {
                            log::warn!(
                                "Failed to render page {} ({:?}): {e}",
                                req.page,
                                req.kind
                            );
                            let _ = out_tx.send(WorkerOutput::PageFailed {
                                page: req.page,
                                kind: req.kind,
                                generation: req.generation,
                            });
                            on_ready();
                        }
                    }
                }
            })
            .context("Failed to spawn PDFium worker thread")?;

        let meta = meta_rx
            .recv()
            .context("PDFium worker terminated during startup")??;

        Ok((
            Self {
                cmd_tx,
                out_rx,
                in_flight: HashMap::new(),
            },
            meta,
        ))
    }

    pub fn request(
        &mut self,
        page: usize,
        target_width: u32,
        crop_uv: [f32; 4],
        kind: RenderKind,
        high_priority: bool,
        generation: u64,
    ) {
        let key = (page, kind);
        if self.in_flight.get(&key) == Some(&generation) && !high_priority {
            return;
        }
        self.in_flight.insert(key, generation);
        let _ = self.cmd_tx.send(WorkerCommand::Render(RenderRequest {
            page,
            target_width,
            crop_uv,
            kind,
            high_priority,
            generation,
        }));
    }

    pub fn request_notes_extraction(&self, layout: NotesLayout) {
        let _ = self.cmd_tx.send(WorkerCommand::ExtractNotes(layout));
    }

    pub fn poll_completed(&mut self) -> Vec<WorkerOutput> {
        let mut out = Vec::new();
        while let Ok(item) = self.out_rx.try_recv() {
            match &item {
                WorkerOutput::Page(p) => {
                    let key = (p.page, p.kind);
                    if self.in_flight.get(&key) == Some(&p.generation) {
                        self.in_flight.remove(&key);
                    }
                }
                WorkerOutput::PageFailed {
                    page,
                    kind,
                    generation,
                } => {
                    let key = (*page, *kind);
                    if self.in_flight.get(&key) == Some(generation) {
                        self.in_flight.remove(&key);
                    }
                }
                WorkerOutput::Notes(_) | WorkerOutput::TextLayout { .. } => {}
            }
            out.push(item);
        }
        out
    }

    pub fn cancel_kind(&mut self, kind: RenderKind) {
        self.in_flight.retain(|(_, k), _| *k != kind);
        let _ = self.cmd_tx.send(WorkerCommand::CancelKind(kind));
    }
}

fn ingest_command(
    cmd: WorkerCommand,
    queue: &mut VecDeque<RenderRequest>,
    pending_notes: &mut Option<NotesLayout>,
) {
    match cmd {
        WorkerCommand::Render(req) => push_dedup(queue, req),
        WorkerCommand::CancelKind(kind) => queue.retain(|q| q.kind != kind),
        WorkerCommand::ExtractNotes(layout) => *pending_notes = Some(layout),
    }
}

fn push_dedup(queue: &mut VecDeque<RenderRequest>, req: RenderRequest) {
    queue.retain(|q| !(q.page == req.page && q.kind == req.kind));
    if req.high_priority {
        queue.push_front(req);
    } else {
        queue.push_back(req);
    }
}

fn load_pdfium() -> Result<Pdfium> {
    let mut candidates: Vec<PathBuf> = Vec::new();

    if let Ok(dir) = std::env::var("PDFIUM_LIB_DIR") {
        candidates.push(PathBuf::from(dir));
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            candidates.push(exe_dir.to_path_buf());
            candidates.push(exe_dir.join("libs/pdfium/lib"));
            if let Some(p1) = exe_dir.parent() {
                candidates.push(p1.join("libs/pdfium/lib"));
                if let Some(p2) = p1.parent() {
                    candidates.push(p2.join("libs/pdfium/lib"));
                }
            }
        }
    }

    candidates.push(PathBuf::from("libs/pdfium/lib"));
    candidates.push(PathBuf::from("/opt/homebrew/lib"));
    candidates.push(PathBuf::from("/usr/local/lib"));
    if let Ok(home) = std::env::var("HOME") {
        candidates.push(Path::new(&home).join(".local/lib"));
    }

    for dir in &candidates {
        let lib_path = Pdfium::pdfium_platform_library_name_at_path(dir);
        if lib_path.exists() {
            if let Ok(bindings) = Pdfium::bind_to_library(&lib_path) {
                log::info!("Loaded PDFium from {}", lib_path.display());
                return Ok(Pdfium::new(bindings));
            }
        }
    }

    if let Ok(bindings) = Pdfium::bind_to_system_library() {
        return Ok(Pdfium::new(bindings));
    }

    Err(anyhow!(
        "Could not locate PDFium shared library (libpdfium.dylib / libpdfium.so). \
         Run `./scripts/fetch-pdfium.sh` or set PDFIUM_LIB_DIR."
    ))
}

/// Render a page (or a normalized top-left sub-region `crop_uv = [u0, v0, u1, v1]`) at exact
/// pixel dimensions with crisp grayscale anti-aliasing (no LCD subpixel fringing on Retina).
fn render_page_cropped(
    page: &PdfPage<'_>,
    target_width: u32,
    crop_uv: [f32; 4],
) -> Result<(u32, u32, Vec<u8>)> {
    let pw = page.width().value.max(1.0);
    let ph = page.height().value.max(1.0);
    let u0 = crop_uv[0].clamp(0.0, 1.0);
    let v0 = crop_uv[1].clamp(0.0, 1.0);
    let u1 = crop_uv[2].clamp(u0 + 0.01, 1.0);
    let v1 = crop_uv[3].clamp(v0 + 0.01, 1.0);

    let crop_w_pts = pw * (u1 - u0);
    let crop_h_pts = ph * (v1 - v0);

    let mut out_w = target_width.clamp(64, 4096);
    let mut out_h = ((out_w as f32) * crop_h_pts / crop_w_pts)
        .round()
        .max(1.0) as u32;
    if out_h > 4096 {
        out_h = 4096;
        out_w = ((out_h as f32) * crop_w_pts / crop_h_pts)
            .round()
            .clamp(1.0, 4096.0) as u32;
    }

    let is_full_page = u0 <= 1e-4 && v0 <= 1e-4 && u1 >= 1.0 - 1e-4 && v1 >= 1.0 - 1e-4;
    let config = if is_full_page {
        PdfRenderConfig::new()
            .set_target_size(out_w as i32, out_h as i32)
            .render_form_data(true)
            .render_annotations(true)
            .use_lcd_text_rendering(false)
    } else {
        let scale_x = out_w as f32 / crop_w_pts;
        let scale_y = out_h as f32 / crop_h_pts;
        let tx = -u0 * pw * scale_x;
        let ty = -v0 * ph * scale_y;
        PdfRenderConfig::new()
            .set_fixed_size(out_w as i32, out_h as i32)
            .render_annotations(true)
            .use_lcd_text_rendering(false)
            .transform(scale_x, 0.0, 0.0, scale_y, tx, ty)
            .map_err(|e| anyhow!("PDF render transform failed: {e}"))?
            .clip(0, 0, out_w as i32, out_h as i32)
    };

    let bitmap = page
        .render_with_config(&config)
        .map_err(|e| anyhow!("PDFium render failed: {e}"))?;
    Ok((
        bitmap.width() as u32,
        bitmap.height() as u32,
        bitmap.as_rgba_bytes().to_vec(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cropped_halves_match_full_double_width_page() {
        let pdf_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("demo/slides.pdf");
        if !pdf_path.exists() {
            return;
        }
        let Ok(pdfium) = load_pdfium() else {
            return;
        };
        let doc = pdfium.load_pdf_from_file(&pdf_path, None).unwrap();
        let page = doc.pages().get(1).unwrap();

        let (fw, fh, full) = render_page_cropped(&page, 640, [0.0, 0.0, 1.0, 1.0]).unwrap();
        let half_w = fw / 2;
        let (lw, lh, left) = render_page_cropped(&page, half_w, [0.0, 0.0, 0.5, 1.0]).unwrap();
        let (rw, rh, right) = render_page_cropped(&page, half_w, [0.5, 0.0, 1.0, 1.0]).unwrap();

        assert_eq!((lw, lh), (half_w, fh));
        assert_eq!((rw, rh), (half_w, fh));

        // Compare mean absolute RGB diff against slicing the full render (should be ~0)
        let mut left_diff: u64 = 0;
        let mut right_diff: u64 = 0;
        for y in 0..fh as usize {
            for x in 0..half_w as usize {
                for c in 0..3 {
                    let li = (y * half_w as usize + x) * 4 + c;
                    let fli = (y * fw as usize + x) * 4 + c;
                    let fri = (y * fw as usize + (x + half_w as usize)) * 4 + c;
                    left_diff += (left[li] as i32 - full[fli] as i32).unsigned_abs() as u64;
                    right_diff += (right[li] as i32 - full[fri] as i32).unsigned_abs() as u64;
                }
            }
        }
        let samples = (fh as u64) * (half_w as u64) * 3;
        let mean_left = left_diff as f64 / samples as f64;
        let mean_right = right_diff as f64 / samples as f64;
        assert!(mean_left < 2.0, "left crop diverged: mean_diff={mean_left:.2}");
        assert!(mean_right < 2.0, "right crop diverged: mean_diff={mean_right:.2}");

        // Also verify vertical top/bottom half crops (`NotesLayout::Top` / `Bottom`)
        let half_h = fh / 2;
        let (tw, th, top) = render_page_cropped(&page, fw, [0.0, 0.0, 1.0, 0.5]).unwrap();
        let (bw, bh, bottom) = render_page_cropped(&page, fw, [0.0, 0.5, 1.0, 1.0]).unwrap();
        assert_eq!((tw, th), (fw, half_h));
        assert_eq!((bw, bh), (fw, half_h));

        let mut top_diff: u64 = 0;
        let mut bottom_diff: u64 = 0;
        for y in 0..half_h as usize {
            for x in 0..fw as usize {
                for c in 0..3 {
                    let ti = (y * fw as usize + x) * 4 + c;
                    let fti = (y * fw as usize + x) * 4 + c;
                    let fbi = ((y + half_h as usize) * fw as usize + x) * 4 + c;
                    top_diff += (top[ti] as i32 - full[fti] as i32).unsigned_abs() as u64;
                    bottom_diff += (bottom[ti] as i32 - full[fbi] as i32).unsigned_abs() as u64;
                }
            }
        }
        let vsamples = (half_h as u64) * (fw as u64) * 3;
        let mean_top = top_diff as f64 / vsamples as f64;
        let mean_bottom = bottom_diff as f64 / vsamples as f64;
        assert!(mean_top < 2.0, "top crop diverged: mean_diff={mean_top:.2}");
        assert!(mean_bottom < 2.0, "bottom crop diverged: mean_diff={mean_bottom:.2}");
    }
}
