mod app;
mod pdf;
mod state;
mod ui;
mod video;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use clap::Parser;

use crate::app::LaunchConfig;
use crate::pdf::{extract_annotations, PdfWorker, RenderKind, WorkerOutput};
use crate::state::{LinkTarget, NoteBlock, NotesLayout, NotesMode};
use crate::video::MpvPlayer;

/// BeamPlay (`bplay`) — Fast, minimalist LaTeX Beamer presenter with dual-screen notes & video.
#[derive(Debug, Parser)]
#[command(name = "bplay", version, about)]
struct Cli {
    /// Path to the Beamer PDF file
    pdf: PathBuf,

    /// Beamer dual-screen notes layout (`auto` detects double-width PDFs)
    #[arg(short, long, value_enum, default_value_t = NotesMode::Auto)]
    notes: NotesMode,

    /// Start on slide number (1-indexed)
    #[arg(short = 'p', long = "page", default_value_t = 1)]
    page: usize,

    /// Open only the Audience window (no Presenter console)
    #[arg(long)]
    single: bool,

    /// Inspect PDF metadata, Beamer notes layout, video annotations, and verify engines without opening windows
    #[arg(long)]
    inspect: bool,
}

fn run_inspect(pdf_path: &Path, notes_mode: NotesMode) -> Result<()> {
    let t0 = Instant::now();
    let (mut worker, meta) = PdfWorker::spawn(pdf_path.to_path_buf(), || {})?;
    let (pw, ph) = meta.page_sizes.first().copied().unwrap_or((0.0, 0.0));
    let layout = NotesLayout::from_mode(notes_mode, pw, ph);

    println!("File:       {}", pdf_path.display());
    println!("Pages:      {}", meta.page_sizes.len());
    println!(
        "Page size:  {:.1} x {:.1} pt (aspect {:.2}:1)",
        pw,
        ph,
        if ph > 0.0 { pw / ph } else { 0.0 }
    );
    println!("Notes mode: {} (requested: {:?})", layout.label(), notes_mode);

    // Benchmark first-page Retina render + Beamer notes text extraction
    let rt0 = Instant::now();
    worker.request(0, 2400, layout.content_uv(), RenderKind::Audience, true, 1);
    if layout.has_notes() {
        worker.request_notes_extraction(layout);
    }
    let mut rendered = None;
    let mut extracted_notes = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        for item in worker.poll_completed() {
            match item {
                WorkerOutput::Page(p) => rendered = Some(p),
                WorkerOutput::Notes(n) => extracted_notes = Some(n),
                WorkerOutput::PageFailed { .. } | WorkerOutput::TextLayout { .. } => {}
            }
        }
        if rendered.is_some() && (!layout.has_notes() || extracted_notes.is_some()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    if let Some(r) = rendered {
        println!(
            "PDFium:     OK (rendered page 1 at {}x{} in {:.1} ms)",
            r.width,
            r.height,
            rt0.elapsed().as_secs_f64() * 1000.0
        );
    } else {
        println!("PDFium:     TIMEOUT");
    }
    if let Some(notes_map) = extracted_notes {
        println!("Notes text: {} slide(s) with extracted Beamer notes", notes_map.len());
        let mut note_pages: Vec<usize> = notes_map.keys().copied().collect();
        note_pages.sort_unstable();
        for p in note_pages.into_iter().take(4) {
            println!("  - Slide {}:", p + 1);
            for b in notes_map[&p].iter().take(6) {
                let text = b.debug_formatted();
                match b {
                    NoteBlock::Paragraph(_) => println!("      {text}"),
                    NoteBlock::Bullet { level, .. } => {
                        let pad = if *level == 0 { "•" } else { "  –" };
                        println!("      {pad} {text}");
                    }
                    NoteBlock::Numbered { marker, .. } => println!("      {marker} {text}"),
                }
            }
        }
    }

    // Extract video & link annotations
    let annots = extract_annotations(pdf_path)?;
    let videos = annots.videos;
    let total_links: usize = annots.links.values().map(|v| v.len()).sum();
    let page_links: usize = annots
        .links
        .values()
        .flatten()
        .filter(|l| matches!(l.target, LinkTarget::Page(_)))
        .count();
    let uri_links = total_links - page_links;
    println!(
        "Links:      {} total ({} internal slide jumps, {} external URLs)",
        total_links, page_links, uri_links
    );

    let mut pages: Vec<usize> = videos.keys().copied().collect();
    pages.sort_unstable();
    let total_vids: usize = videos.values().map(|v| v.len()).sum();
    println!("Videos:     {} annotation(s) across {} slide(s)", total_vids, pages.len());

    let mut first_existing_video: Option<PathBuf> = None;
    for p in pages {
        for v in &videos[&p] {
            let exists = v.path.exists();
            if exists && first_existing_video.is_none() {
                first_existing_video = Some(v.path.clone());
            }
            let content_rect = layout.map_rect_to_content(v.page_rect);
            println!(
                "  - Slide {:>2}: {} [{}] rect={:?} loop={} auto={}",
                p + 1,
                v.raw_path,
                if exists { "FOUND" } else { "MISSING" },
                content_rect.map(|r| r.map(|x| (x * 100.0).round() / 100.0)),
                v.loop_video,
                v.autostart
            );
        }
    }

    // Verify libmpv + decode first frame of first existing video if any
    match MpvPlayer::new(|| {}) {
        Ok(mut mpv) => {
            if let Some(vpath) = first_existing_video {
                let vt0 = Instant::now();
                mpv.load(&vpath, true, false)?;
                let mut decoded = None;
                let vdeadline = Instant::now() + Duration::from_secs(3);
                while Instant::now() < vdeadline {
                    if let Some((w, h, rgba)) = mpv.render_if_updated(1280, 720) {
                        let non_zero = rgba.iter().take(4096).any(|&b| b != 0);
                        decoded = Some((w, h, non_zero));
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                mpv.stop();
                match decoded {
                    Some((w, h, non_zero)) => println!(
                        "libmpv:     OK (decoded {} -> {}x{}, non_zero={}, in {:.1} ms)",
                        vpath.file_name().and_then(|s| s.to_str()).unwrap_or(""),
                        w,
                        h,
                        non_zero,
                        vt0.elapsed().as_secs_f64() * 1000.0
                    ),
                    None => println!("libmpv:     Loaded, but timed out waiting for first frame"),
                }
            } else {
                println!("libmpv:     OK (initialized; no local video file to probe)");
            }
        }
        Err(e) => {
            println!("libmpv:     UNAVAILABLE ({e})");
        }
    }

    println!("Total inspect time: {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0);
    Ok(())
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let cli = Cli::parse();
    if !cli.pdf.exists() {
        bail!("PDF file not found: {}", cli.pdf.display());
    }

    let pdf_path = cli.pdf.canonicalize().unwrap_or(cli.pdf);

    if cli.inspect {
        return run_inspect(&pdf_path, cli.notes);
    }

    app::run(LaunchConfig {
        pdf_path,
        notes_mode: cli.notes,
        start_page: cli.page.saturating_sub(1),
        single_window: cli.single,
    })
}
