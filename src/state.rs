use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use clap::ValueEnum;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum NotesMode {
    /// Automatically detect Beamer dual-screen notes from page aspect ratio
    Auto,
    /// Standard single-slide PDF without notes
    None,
    /// Beamer `show notes on second screen=right`
    Right,
    /// Beamer `show notes on second screen=left`
    Left,
    /// Beamer `show notes on second screen=top`
    Top,
    /// Beamer `show notes on second screen=bottom`
    Bottom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotesLayout {
    None,
    Right,
    Left,
    Top,
    Bottom,
}

impl NotesLayout {
    pub const ALL: &'static [Self] = &[
        Self::None,
        Self::Right,
        Self::Left,
        Self::Top,
        Self::Bottom,
    ];

    pub fn from_mode(mode: NotesMode, page_width: f32, page_height: f32) -> Self {
        match mode {
            NotesMode::None => Self::None,
            NotesMode::Right => Self::Right,
            NotesMode::Left => Self::Left,
            NotesMode::Top => Self::Top,
            NotesMode::Bottom => Self::Bottom,
            NotesMode::Auto => {
                if page_height > 0.0 && (page_width / page_height) >= 2.2 {
                    Self::Right
                } else {
                    Self::None
                }
            }
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::None => Self::Right,
            Self::Right => Self::Left,
            Self::Left => Self::Bottom,
            Self::Bottom => Self::Top,
            Self::Top => Self::None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Off",
            Self::Right => "Right",
            Self::Left => "Left",
            Self::Top => "Top",
            Self::Bottom => "Bottom",
        }
    }

    pub fn has_notes(self) -> bool {
        self != Self::None
    }

    /// UV rect `(min_x, min_y, max_x, max_y)` in `[0, 1]` for the audience slide content.
    pub fn content_uv(self) -> [f32; 4] {
        match self {
            Self::None => [0.0, 0.0, 1.0, 1.0],
            Self::Right => [0.0, 0.0, 0.5, 1.0],
            Self::Left => [0.5, 0.0, 1.0, 1.0],
            Self::Bottom => [0.0, 0.0, 1.0, 0.5],
            Self::Top => [0.0, 0.5, 1.0, 1.0],
        }
    }

    /// UV rect `(min_x, min_y, max_x, max_y)` in `[0, 1]` for the speaker notes region.
    pub fn notes_uv(self) -> Option<[f32; 4]> {
        match self {
            Self::None => None,
            Self::Right => Some([0.5, 0.0, 1.0, 1.0]),
            Self::Left => Some([0.0, 0.0, 0.5, 1.0]),
            Self::Bottom => Some([0.0, 0.5, 1.0, 1.0]),
            Self::Top => Some([0.0, 0.0, 1.0, 0.5]),
        }
    }

    /// Effective aspect ratio (width / height) of the slide content portion.
    pub fn content_aspect(self, page_width: f32, page_height: f32) -> f32 {
        if page_height <= 0.0 {
            return 16.0 / 9.0;
        }
        let raw = page_width / page_height;
        match self {
            Self::None => raw,
            Self::Right | Self::Left => raw * 0.5,
            Self::Top | Self::Bottom => raw * 2.0,
        }
    }

    /// Map a page-normalized top-left rect `[x0, y0, x1, y1]` into content-normalized `[0, 1]` coords.
    /// Returns `None` if the rect lies outside the content region.
    pub fn map_rect_to_content(self, page_rect: [f32; 4]) -> Option<[f32; 4]> {
        let [u0, v0, u1, v1] = self.content_uv();
        let uw = u1 - u0;
        let vh = v1 - v0;
        let cx0 = (page_rect[0] - u0) / uw;
        let cy0 = (page_rect[1] - v0) / vh;
        let cx1 = (page_rect[2] - u0) / uw;
        let cy1 = (page_rect[3] - v0) / vh;

        if cx1 <= 0.0 || cx0 >= 1.0 || cy1 <= 0.0 || cy0 >= 1.0 {
            return None;
        }
        Some([
            cx0.clamp(0.0, 1.0),
            cy0.clamp(0.0, 1.0),
            cx1.clamp(0.0, 1.0),
            cy1.clamp(0.0, 1.0),
        ])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotesViewMode {
    /// Extracted text rendered natively in dark teleprompter style
    Text,
    /// Original cropped Beamer notes PDF page image
    PdfPage,
}

impl NotesViewMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::Text => Self::PdfPage,
            Self::PdfPage => Self::Text,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptKind {
    Normal,
    Superscript,
    Subscript,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextStyle {
    Regular,
    Italic,
    Bold,
}

#[derive(Debug, Clone)]
pub struct NoteSpan {
    pub text: String,
    pub script: ScriptKind,
    pub style: TextStyle,
}

#[derive(Debug, Clone)]
pub enum NoteBlock {
    Paragraph(Vec<NoteSpan>),
    Bullet { level: u8, spans: Vec<NoteSpan> },
    Numbered { marker: String, spans: Vec<NoteSpan> },
}

impl NoteBlock {
    pub fn spans(&self) -> &[NoteSpan] {
        match self {
            Self::Paragraph(s)
            | Self::Bullet { spans: s, .. }
            | Self::Numbered { spans: s, .. } => s,
        }
    }

    pub fn spans_mut(&mut self) -> &mut Vec<NoteSpan> {
        match self {
            Self::Paragraph(s)
            | Self::Bullet { spans: s, .. }
            | Self::Numbered { spans: s, .. } => s,
        }
    }

    /// Plain diagnostic representation showing `_{sub}` and `^{sup}` for `--inspect`.
    pub fn debug_formatted(&self) -> String {
        let mut out = String::new();
        for span in self.spans() {
            match span.script {
                ScriptKind::Normal => out.push_str(&span.text),
                ScriptKind::Subscript => {
                    out.push_str("_{");
                    out.push_str(&span.text);
                    out.push('}');
                }
                ScriptKind::Superscript => {
                    out.push_str("^{");
                    out.push_str(&span.text);
                    out.push('}');
                }
            }
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenOverlay {
    None,
    Black,
    White,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerTool {
    None,
    Laser,
    Pen,
    Highlighter,
    Eraser,
}

pub const PEN_PALETTE: &[[u8; 3]] = &[
    [255, 59, 48],  // Coral Red
    [45, 127, 249], // Electric Blue
    [40, 200, 64],  // Emerald Green
    [255, 204, 0],  // Amber Yellow
    [28, 28, 32],   // Ink Black
];

pub const PEN_WIDTHS: &[f32] = &[0.0028, 0.0052, 0.0090];

#[derive(Debug, Clone)]
pub struct TextCharBox {
    /// Normalized `[x0, y0, x1, y1]` in full-page top-left coordinates `[0..1]`.
    pub page_rect: [f32; 4],
    pub ch: char,
}

#[derive(Debug, Clone, Default)]
pub struct PageTextLayout {
    pub chars: Vec<TextCharBox>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextSelection {
    pub start: usize,
    pub end: usize,
}

impl TextSelection {
    pub fn ordered(self) -> (usize, usize) {
        if self.start <= self.end {
            (self.start, self.end)
        } else {
            (self.end, self.start)
        }
    }
}

impl PageTextLayout {
    /// Direct hit test for I-beam hover feedback over slide content characters.
    pub fn hit_test(&self, pt: [f32; 2], layout: NotesLayout) -> Option<usize> {
        let pad_x = 0.004;
        let pad_y = 0.006;
        for (i, c) in self.chars.iter().enumerate() {
            if c.ch.is_whitespace() {
                continue;
            }
            let Some(r) = layout.map_rect_to_content(c.page_rect) else {
                continue;
            };
            if pt[0] >= r[0] - pad_x
                && pt[0] <= r[2] + pad_x
                && pt[1] >= r[1] - pad_y
                && pt[1] <= r[3] + pad_y
            {
                return Some(i);
            }
        }
        None
    }

    /// Nearest character in the slide content region, heavily weighting vertical line proximity
    /// so multi-line drag selection behaves like macOS Preview / Chrome PDF viewer.
    pub fn nearest_char(&self, pt: [f32; 2], layout: NotesLayout) -> Option<usize> {
        if let Some(hit) = self.hit_test(pt, layout) {
            return Some(hit);
        }
        let mut best: Option<(usize, f32)> = None;
        for (i, c) in self.chars.iter().enumerate() {
            if c.ch.is_whitespace() {
                continue;
            }
            let Some(r) = layout.map_rect_to_content(c.page_rect) else {
                continue;
            };
            let cx = (r[0] + r[2]) * 0.5;
            let cy = (r[1] + r[3]) * 0.5;
            let dx = (pt[0] - cx).abs();
            let dy = if pt[1] >= r[1] && pt[1] <= r[3] {
                0.0
            } else {
                (pt[1] - cy).abs()
            };
            // Strongly prefer characters on the same horizontal text line
            let score = dx + dy * 4.5;
            if best.map(|(_, bs)| score < bs).unwrap_or(true) {
                best = Some((i, score));
            }
        }
        best.map(|(idx, _)| idx)
    }

    /// Expand a character index to the surrounding word (`(start, end)` inclusive).
    pub fn word_bounds(&self, idx: usize) -> (usize, usize) {
        if idx >= self.chars.len() {
            return (0, 0);
        }
        let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
        if !is_word(self.chars[idx].ch) {
            return (idx, idx);
        }
        let mut start = idx;
        while start > 0 && is_word(self.chars[start - 1].ch) {
            start -= 1;
        }
        let mut end = idx;
        while end + 1 < self.chars.len() && is_word(self.chars[end + 1].ch) {
            end += 1;
        }
        (start, end)
    }

    /// Merge selected character boxes into clean per-line highlight rectangles in content coords.
    pub fn merged_rects(&self, sel: TextSelection, layout: NotesLayout) -> Vec<[f32; 4]> {
        if self.chars.is_empty() {
            return Vec::new();
        }
        let (s, e) = sel.ordered();
        let s = s.min(self.chars.len() - 1);
        let e = e.min(self.chars.len() - 1);

        let mut line_rects: Vec<[f32; 4]> = Vec::new();

        for c in &self.chars[s..=e] {
            if c.ch.is_whitespace() || c.ch.is_control() {
                continue;
            }
            let Some(r) = layout.map_rect_to_content(c.page_rect) else {
                continue;
            };
            let rh = (r[3] - r[1]).max(0.005);
            let r_cy = (r[1] + r[3]) * 0.5;

            if let Some(last) = line_rects.last_mut() {
                let lh = (last[3] - last[1]).max(0.005);
                let l_cy = (last[1] + last[3]) * 0.5;
                let same_line = (r_cy - l_cy).abs() <= lh.max(rh) * 0.65;
                let reasonable_gap = r[0] >= last[0] - 0.02 && (r[0] - last[2]) <= 0.22;
                if same_line && reasonable_gap {
                    last[0] = last[0].min(r[0]);
                    last[1] = last[1].min(r[1]);
                    last[2] = last[2].max(r[2]);
                    last[3] = last[3].max(r[3]);
                    continue;
                }
            }
            line_rects.push(r);
        }

        line_rects
    }
}

#[derive(Debug, Clone)]
pub struct PenStroke {
    pub color: [u8; 4],
    pub width: f32,
    pub points: Vec<[f32; 2]>,
}

#[derive(Debug, Clone)]
pub enum LinkTarget {
    Page(usize),
    Uri(String),
}

#[derive(Debug, Clone)]
pub struct LinkAnnotation {
    /// Normalized `[x0, y0, x1, y1]` in full-page top-left coordinates `[0..1]`.
    pub page_rect: [f32; 4],
    pub target: LinkTarget,
}

#[derive(Debug, Default, Clone)]
pub struct PageAnnotations {
    pub videos: HashMap<usize, Vec<VideoAnnotation>>,
    pub links: HashMap<usize, Vec<LinkAnnotation>>,
}

#[derive(Debug, Clone)]
pub struct VideoAnnotation {
    #[allow(dead_code)]
    pub page: usize,
    /// Normalized `[x0, y0, x1, y1]` in full-page top-left coordinates `[0..1]`.
    pub page_rect: [f32; 4],
    /// Resolved path on disk to the video file.
    pub path: PathBuf,
    /// Original path string from the PDF annotation (for display / debugging).
    pub raw_path: String,
    #[allow(dead_code)]
    pub show_controls: bool,
    pub autostart: bool,
    pub loop_video: bool,
}

#[derive(Debug, Clone)]
pub struct TimerState {
    accumulated: Duration,
    started_at: Option<Instant>,
}

impl TimerState {
    pub fn new() -> Self {
        Self {
            accumulated: Duration::ZERO,
            started_at: Some(Instant::now()),
        }
    }

    pub fn elapsed(&self) -> Duration {
        match self.started_at {
            Some(t) => self.accumulated + t.elapsed(),
            None => self.accumulated,
        }
    }

    pub fn is_running(&self) -> bool {
        self.started_at.is_some()
    }

    pub fn toggle(&mut self) {
        if let Some(t) = self.started_at.take() {
            self.accumulated += t.elapsed();
        } else {
            self.started_at = Some(Instant::now());
        }
    }

    pub fn reset(&mut self) {
        self.accumulated = Duration::ZERO;
        self.started_at = Some(Instant::now());
    }

    pub fn formatted(&self) -> String {
        let secs = self.elapsed().as_secs();
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        let s = secs % 60;
        if h > 0 {
            format!("{h:02}:{m:02}:{s:02}")
        } else {
            format!("{m:02}:{s:02}")
        }
    }
}

pub const VIDEO_SPEEDS: &[f64] = &[0.5, 1.0, 1.5, 2.0, 3.0];

pub fn step_video_speed(current: f64, delta: isize) -> f64 {
    let idx = VIDEO_SPEEDS
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| (*a - current).abs().total_cmp(&(*b - current).abs()))
        .map(|(i, _)| i)
        .unwrap_or(1);
    let next = (idx as isize + delta).clamp(0, (VIDEO_SPEEDS.len() - 1) as isize) as usize;
    VIDEO_SPEEDS[next]
}

#[derive(Debug, Clone)]
pub struct VideoSlotStatus {
    pub loaded: bool,
    pub paused: bool,
    pub position: f64,
    pub duration: f64,
    pub muted: bool,
    pub volume: f64,
    pub speed: f64,
    pub looping: bool,
}

impl Default for VideoSlotStatus {
    fn default() -> Self {
        Self {
            loaded: false,
            paused: true,
            position: 0.0,
            duration: 0.0,
            muted: true,
            volume: 80.0,
            speed: 1.0,
            looping: false,
        }
    }
}

pub struct PresentationState {
    #[allow(dead_code)]
    pub pdf_path: PathBuf,
    pub title: String,
    pub current_page: usize,
    pub total_pages: usize,
    pub page_sizes: Vec<(f32, f32)>,
    pub notes_layout: NotesLayout,
    pub notes_view_mode: NotesViewMode,
    pub notes_text: HashMap<usize, Vec<NoteBlock>>,
    pub page_text_layouts: HashMap<usize, PageTextLayout>,
    pub text_selections: Vec<TextSelection>,
    pub active_selection_anchor: Option<usize>,
    pub overlay: ScreenOverlay,
    pub pointer_tool: PointerTool,
    pub pen_color: [u8; 3],
    pub pen_width: f32,
    pub laser_pos: Option<[f32; 2]>,
    pub strokes: HashMap<usize, Vec<PenStroke>>,
    pub overview_open: bool,
    pub help_open: bool,
    pub timer: TimerState,
    pub videos_by_page: HashMap<usize, Vec<VideoAnnotation>>,
    pub links_by_page: HashMap<usize, Vec<LinkAnnotation>>,
    pub video_slots: HashMap<usize, VideoSlotStatus>,
    pub focused_video: Option<usize>,
    pub toast: Option<(String, Instant)>,
    pub audience_fullscreen: bool,
    pub audience_monitor_idx: usize,
    pub presenter_monitor_idx: usize,
    pub monitor_count: usize,
}

impl PresentationState {
    pub fn new(
        pdf_path: PathBuf,
        page_sizes: Vec<(f32, f32)>,
        notes_mode: NotesMode,
        start_page: usize,
        annotations: PageAnnotations,
    ) -> Self {
        let total_pages = page_sizes.len().max(1);
        let (pw, ph) = page_sizes.first().copied().unwrap_or((16.0, 9.0));
        let notes_layout = NotesLayout::from_mode(notes_mode, pw, ph);
        let title = pdf_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("BeamPlay")
            .to_string();

        Self {
            pdf_path,
            title,
            current_page: start_page.min(total_pages.saturating_sub(1)),
            total_pages,
            page_sizes,
            notes_layout,
            notes_view_mode: NotesViewMode::Text,
            notes_text: HashMap::new(),
            page_text_layouts: HashMap::new(),
            text_selections: Vec::new(),
            active_selection_anchor: None,
            overlay: ScreenOverlay::None,
            pointer_tool: PointerTool::None,
            pen_color: PEN_PALETTE[0],
            pen_width: PEN_WIDTHS[1],
            laser_pos: None,
            strokes: HashMap::new(),
            overview_open: false,
            help_open: false,
            timer: TimerState::new(),
            videos_by_page: annotations.videos,
            links_by_page: annotations.links,
            video_slots: HashMap::new(),
            focused_video: None,
            toast: None,
            audience_fullscreen: false,
            audience_monitor_idx: 0,
            presenter_monitor_idx: 0,
            monitor_count: 1,
        }
    }

    pub fn current_page_size(&self) -> (f32, f32) {
        self.page_sizes
            .get(self.current_page)
            .copied()
            .unwrap_or((16.0, 9.0))
    }

    pub fn page_size(&self, page: usize) -> (f32, f32) {
        self.page_sizes.get(page).copied().unwrap_or((16.0, 9.0))
    }

    pub fn current_videos(&self) -> &[VideoAnnotation] {
        self.videos_by_page
            .get(&self.current_page)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    pub fn any_video_playing(&self) -> bool {
        self.video_slots.values().any(|s| s.loaded && !s.paused)
    }

    pub fn show_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    pub fn active_toast(&self) -> Option<&str> {
        let (msg, at) = self.toast.as_ref()?;
        if at.elapsed() < Duration::from_secs(2) {
            Some(msg.as_str())
        } else {
            None
        }
    }

    pub fn goto_page(&mut self, page: usize) -> bool {
        let clamped = page.min(self.total_pages.saturating_sub(1));
        if clamped != self.current_page {
            self.current_page = clamped;
            self.laser_pos = None;
            self.text_selections.clear();
            self.active_selection_anchor = None;
            true
        } else {
            false
        }
    }

    pub fn clear_text_selections(&mut self) {
        self.text_selections.clear();
        self.active_selection_anchor = None;
    }

    pub fn next_page(&mut self) -> bool {
        self.goto_page(self.current_page.saturating_add(1))
    }

    pub fn prev_page(&mut self) -> bool {
        self.goto_page(self.current_page.saturating_sub(1))
    }

    pub fn clear_current_strokes(&mut self) {
        self.strokes.remove(&self.current_page);
    }

    pub fn undo_last_stroke(&mut self) -> bool {
        if let Some(list) = self.strokes.get_mut(&self.current_page) {
            list.pop().is_some()
        } else {
            false
        }
    }

    /// Erase any stroke on the current slide that passes within `radius` (normalized coords) of `pt`.
    pub fn erase_strokes_near(&mut self, pt: [f32; 2], radius: f32) -> bool {
        let Some(list) = self.strokes.get_mut(&self.current_page) else {
            return false;
        };
        let r2 = radius * radius;
        let before = list.len();
        list.retain(|stroke| !stroke_hits_point(stroke, pt, r2));
        list.len() != before
    }
}

fn stroke_hits_point(stroke: &PenStroke, pt: [f32; 2], r2: f32) -> bool {
    if stroke.points.is_empty() {
        return false;
    }
    if stroke.points.len() == 1 {
        let dx = stroke.points[0][0] - pt[0];
        let dy = stroke.points[0][1] - pt[1];
        return dx * dx + dy * dy <= r2;
    }
    for seg in stroke.points.windows(2) {
        if dist_sq_point_to_segment(pt, seg[0], seg[1]) <= r2 {
            return true;
        }
    }
    false
}

fn dist_sq_point_to_segment(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let len2 = abx * abx + aby * aby;
    if len2 <= 1e-10 {
        let dx = p[0] - a[0];
        let dy = p[1] - a[1];
        return dx * dx + dy * dy;
    }
    let t = (((p[0] - a[0]) * abx + (p[1] - a[1]) * aby) / len2).clamp(0.0, 1.0);
    let cx = a[0] + t * abx;
    let cy = a[1] + t * aby;
    let dx = p[0] - cx;
    let dy = p[1] - cy;
    dx * dx + dy * dy
}
