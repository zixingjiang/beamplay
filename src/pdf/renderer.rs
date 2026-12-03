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
    Full,
    Thumbnail,
}

#[derive(Debug, Clone)]
pub struct RenderRequest {
    pub page: usize,
    pub target_width: u32,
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
    in_flight: HashSet<(usize, RenderKind)>,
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

                    if let Ok(page) = document.pages().get(req.page as u16) {
                        let target_w = req.target_width.clamp(64, 6144) as i32;
                        let config = PdfRenderConfig::new()
                            .set_target_width(target_w)
                            .set_maximum_height(4096)
                            .render_form_data(true)
                            .render_annotations(true)
                            .use_lcd_text_rendering(true);

                        if let Ok(bitmap) = page.render_with_config(&config) {
                            let width = bitmap.width() as u32;
                            let height = bitmap.height() as u32;
                            let rgba = bitmap.as_rgba_bytes().to_vec();
                            let _ = out_tx.send(WorkerOutput::Page(RenderedPage {
                                page: req.page,
                                kind: req.kind,
                                width,
                                height,
                                rgba,
                                generation: req.generation,
                            }));
                            // Extract character layout once per full-res page (<0.5ms) for instant text highlighting
                            if req.kind == RenderKind::Full && extracted_text_pages.insert(req.page)
                            {
                                let layout = extract_page_text_layout(&document, req.page);
                                let _ = out_tx.send(WorkerOutput::TextLayout {
                                    page: req.page,
                                    layout,
                                });
                            }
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
                in_flight: HashSet::new(),
            },
            meta,
        ))
    }

    pub fn request(
        &mut self,
        page: usize,
        target_width: u32,
        kind: RenderKind,
        high_priority: bool,
        generation: u64,
    ) {
        if self.in_flight.contains(&(page, kind)) {
            return;
        }
        self.in_flight.insert((page, kind));
        let _ = self.cmd_tx.send(WorkerCommand::Render(RenderRequest {
            page,
            target_width,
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
            if let WorkerOutput::Page(ref p) = item {
                self.in_flight.remove(&(p.page, p.kind));
            }
            out.push(item);
        }
        out
    }

    pub fn cancel_kind(&mut self, kind: RenderKind) {
        self.in_flight.retain(|(_, k)| *k != kind);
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
