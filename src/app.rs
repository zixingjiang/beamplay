use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use egui_wgpu::ScreenDescriptor;
use lru::LruCache;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::monitor::MonitorHandle;
use winit::window::{Fullscreen, Window, WindowAttributes, WindowId};

use crate::pdf::{extract_annotations, PdfWorker, RenderKind, WorkerOutput};
use crate::state::{
    step_video_speed, NotesLayout, NotesMode, NotesViewMode, PageAnnotations, PenStroke,
    PointerTool, PresentationState, ScreenOverlay, TextSelection, VideoSlotStatus,
};
use crate::ui::audience::draw_audience_ui;
use crate::ui::highlight::TextHighlightResources;
use crate::ui::presenter::draw_presenter_ui;
use crate::ui::{apply_theme, enable_cjk_fonts, text_needs_cjk_font, UiAction};
use crate::video::MpvPlayer;

#[derive(Debug)]
pub enum AppEvent {
    PdfRendered,
    VideoFrameReady,
    AnnotationsLoaded(PageAnnotations),
}

#[derive(Debug, Clone)]
pub struct LaunchConfig {
    pub pdf_path: PathBuf,
    pub notes_mode: NotesMode,
    pub start_page: usize,
    pub single_window: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowRole {
    Presenter,
    Audience,
}

struct GpuImage {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    width: u32,
    height: u32,
}

struct WindowHost {
    role: WindowRole,
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    surface_config: wgpu::SurfaceConfiguration,
    egui_ctx: egui::Context,
    egui_state: egui_winit::State,
    egui_renderer: egui_wgpu::Renderer,
    slide_tex_ids: HashMap<usize, egui::TextureId>,
    notes_tex_ids: HashMap<usize, egui::TextureId>,
    thumb_tex_ids: HashMap<usize, egui::TextureId>,
    video_tex_ids: HashMap<usize, egui::TextureId>,
    next_repaint: Option<Instant>,
    cjk_font_loaded: bool,
}

impl WindowHost {
    fn new(
        role: WindowRole,
        window: Arc<Window>,
        instance: &wgpu::Instance,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        surface_format: wgpu::TextureFormat,
        include_cjk: bool,
    ) -> Result<Self> {
        let surface = instance
            .create_surface(Arc::clone(&window))
            .context("Failed to create wgpu surface")?;
        let caps = surface.get_capabilities(adapter);
        let format = if caps.formats.contains(&surface_format) {
            surface_format
        } else {
            caps.formats[0]
        };

        let size = window.inner_size();
        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 1,
        };
        surface.configure(device, &surface_config);

        let egui_ctx = egui::Context::default();
        let is_presenter = role == WindowRole::Presenter;
        apply_theme(&egui_ctx, is_presenter, is_presenter && include_cjk);

        let egui_state = egui_winit::State::new(
            egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            None,
        );
        let mut egui_renderer = egui_wgpu::Renderer::new(device, format, None, 1, false);
        egui_renderer
            .callback_resources
            .insert(TextHighlightResources::new(device, format, PDF_SAMPLER_DESC));

        Ok(Self {
            role,
            window,
            surface,
            surface_config,
            egui_ctx,
            egui_state,
            egui_renderer,
            slide_tex_ids: HashMap::new(),
            notes_tex_ids: HashMap::new(),
            thumb_tex_ids: HashMap::new(),
            video_tex_ids: HashMap::new(),
            next_repaint: None,
            cjk_font_loaded: is_presenter && include_cjk,
        })
    }

    fn ensure_cjk_fonts(&mut self) {
        if self.role == WindowRole::Presenter && !self.cjk_font_loaded {
            enable_cjk_fonts(&self.egui_ctx);
            self.cjk_font_loaded = true;
        }
    }

    fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.surface_config.width = width;
        self.surface_config.height = height;
        self.surface.configure(device, &self.surface_config);
    }

    fn register_slide_page(&mut self, device: &wgpu::Device, page: usize, img: &GpuImage) {
        if let Some(old_id) = self.slide_tex_ids.get(&page).copied() {
            self.egui_renderer.update_egui_texture_from_wgpu_texture(
                device,
                &img.view,
                wgpu::FilterMode::Linear,
                old_id,
            );
        } else {
            let id = self.egui_renderer.register_native_texture(
                device,
                &img.view,
                wgpu::FilterMode::Linear,
            );
            self.slide_tex_ids.insert(page, id);
        }
        if let Some(hl) = self
            .egui_renderer
            .callback_resources
            .get_mut::<TextHighlightResources>()
        {
            hl.register_page(device, page, &img.view);
        }
    }

    fn free_slide_page(&mut self, page: usize) {
        if let Some(id) = self.slide_tex_ids.remove(&page) {
            self.egui_renderer.free_texture(&id);
        }
        if let Some(hl) = self
            .egui_renderer
            .callback_resources
            .get_mut::<TextHighlightResources>()
        {
            hl.free_page(page);
        }
    }

    fn register_notes_page(&mut self, device: &wgpu::Device, page: usize, img: &GpuImage) {
        if let Some(old_id) = self.notes_tex_ids.get(&page).copied() {
            self.egui_renderer.update_egui_texture_from_wgpu_texture(
                device,
                &img.view,
                wgpu::FilterMode::Linear,
                old_id,
            );
        } else {
            let id = self.egui_renderer.register_native_texture(
                device,
                &img.view,
                wgpu::FilterMode::Linear,
            );
            self.notes_tex_ids.insert(page, id);
        }
    }

    fn free_notes_page(&mut self, page: usize) {
        if let Some(id) = self.notes_tex_ids.remove(&page) {
            self.egui_renderer.free_texture(&id);
        }
    }

    fn clear_all_pdf_textures(&mut self) {
        let slide_pages: Vec<usize> = self.slide_tex_ids.keys().copied().collect();
        for p in slide_pages {
            self.free_slide_page(p);
        }
        let notes_pages: Vec<usize> = self.notes_tex_ids.keys().copied().collect();
        for p in notes_pages {
            self.free_notes_page(p);
        }
        for (_, id) in self.thumb_tex_ids.drain() {
            self.egui_renderer.free_texture(&id);
        }
    }

    fn register_thumbnail(&mut self, device: &wgpu::Device, page: usize, img: &GpuImage) {
        if let Some(old_id) = self.thumb_tex_ids.get(&page).copied() {
            self.egui_renderer.update_egui_texture_from_wgpu_texture(
                device,
                &img.view,
                wgpu::FilterMode::Linear,
                old_id,
            );
        } else {
            let id = self.egui_renderer.register_native_texture(
                device,
                &img.view,
                wgpu::FilterMode::Linear,
            );
            self.thumb_tex_ids.insert(page, id);
        }
    }

    fn register_video_slot(&mut self, device: &wgpu::Device, idx: usize, img: &GpuImage) {
        if let Some(old_id) = self.video_tex_ids.get(&idx).copied() {
            self.egui_renderer.update_egui_texture_from_wgpu_texture(
                device,
                &img.view,
                wgpu::FilterMode::Linear,
                old_id,
            );
        } else {
            let id = self.egui_renderer.register_native_texture(
                device,
                &img.view,
                wgpu::FilterMode::Linear,
            );
            self.video_tex_ids.insert(idx, id);
        }
    }

    fn clear_video_slots(&mut self) {
        for (_, id) in self.video_tex_ids.drain() {
            self.egui_renderer.free_texture(&id);
        }
    }
}

struct GpuState {
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
}

struct ActiveVideoSlot {
    player: MpvPlayer,
    image: Option<GpuImage>,
}

pub struct BeamPlayApp {
    config: LaunchConfig,
    proxy: EventLoopProxy<AppEvent>,
    state: PresentationState,
    pdf_worker: PdfWorker,
    video_slots: HashMap<usize, ActiveVideoSlot>,
    gpu: Option<GpuState>,
    windows: HashMap<WindowId, WindowHost>,
    presenter_id: Option<WindowId>,
    audience_id: Option<WindowId>,
    rendered_layout: NotesLayout,
    audience_cache: LruCache<usize, GpuImage>,
    presenter_cache: LruCache<usize, GpuImage>,
    notes_cache: LruCache<usize, GpuImage>,
    thumb_cache: HashMap<usize, GpuImage>,
    audience_render_width: u32,
    audience_generation: u64,
    presenter_render_width: u32,
    presenter_generation: u64,
    notes_render_width: u32,
    notes_generation: u64,
    thumb_render_width: u32,
    thumb_generation: u64,
    next_timer_tick: Instant,
    modifiers: ModifiersState,
}

pub fn run(config: LaunchConfig) -> Result<()> {
    let event_loop = EventLoop::<AppEvent>::with_user_event()
        .build()
        .context("Failed to create winit event loop")?;
    let proxy = event_loop.create_proxy();

    let pdf_proxy = proxy.clone();
    let (pdf_worker, meta) = PdfWorker::spawn(config.pdf_path.clone(), move || {
        let _ = pdf_proxy.send_event(AppEvent::PdfRendered);
    })?;

    // Parse video & link annotations asynchronously so large PDFs open instantaneously
    let annots_pdf_path = config.pdf_path.clone();
    let annots_proxy = proxy.clone();
    std::thread::Builder::new()
        .name("beamplay-annots".to_string())
        .spawn(move || match extract_annotations(&annots_pdf_path) {
            Ok(annots) => {
                let vcount: usize = annots.videos.values().map(|list| list.len()).sum();
                let lcount: usize = annots.links.values().map(|list| list.len()).sum();
                log::info!(
                    "Parsed {} video and {} link annotations in background",
                    vcount,
                    lcount
                );
                let _ = annots_proxy.send_event(AppEvent::AnnotationsLoaded(annots));
            }
            Err(e) => {
                log::warn!("Annotation extraction warning: {e}");
            }
        })
        .ok();

    log::info!(
        "Loaded {} ({} pages)",
        config.pdf_path.display(),
        meta.page_sizes.len()
    );

    let state = PresentationState::new(
        config.pdf_path.clone(),
        meta.page_sizes,
        config.notes_mode,
        config.start_page,
        PageAnnotations::default(),
    );

    let initial_layout = state.notes_layout;
    let mut app = BeamPlayApp {
        config,
        proxy,
        state,
        pdf_worker,
        video_slots: HashMap::new(),
        gpu: None,
        windows: HashMap::new(),
        presenter_id: None,
        audience_id: None,
        rendered_layout: initial_layout,
        audience_cache: LruCache::new(NonZeroUsize::new(6).unwrap()),
        presenter_cache: LruCache::new(NonZeroUsize::new(4).unwrap()),
        notes_cache: LruCache::new(NonZeroUsize::new(2).unwrap()),
        thumb_cache: HashMap::new(),
        audience_render_width: 0,
        audience_generation: 1,
        presenter_render_width: 0,
        presenter_generation: 1,
        notes_render_width: 0,
        notes_generation: 1,
        thumb_render_width: 0,
        thumb_generation: 1,
        next_timer_tick: Instant::now() + Duration::from_secs(1),
        modifiers: ModifiersState::empty(),
    };

    event_loop.run_app(&mut app)?;
    Ok(())
}

impl BeamPlayApp {
    fn init_windows(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        let monitors: Vec<MonitorHandle> = event_loop.available_monitors().collect();
        self.state.monitor_count = monitors.len().max(1);

        let primary_idx = monitors
            .iter()
            .position(|m| event_loop.primary_monitor().as_ref() == Some(m))
            .unwrap_or(0);
        let secondary_idx = if monitors.len() > 1 {
            (0..monitors.len()).find(|&i| i != primary_idx).unwrap_or(0)
        } else {
            primary_idx
        };

        self.state.presenter_monitor_idx = primary_idx;
        self.state.audience_monitor_idx = secondary_idx;

        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            ..Default::default()
        });

        // Create Audience window first (or Presenter first in dual mode)
        let audience_attrs = WindowAttributes::default()
            .with_title(format!("BeamPlay — {}", self.state.title))
            .with_inner_size(LogicalSize::new(1024.0, 640.0));
        let audience_win = Arc::new(
            event_loop
                .create_window(audience_attrs)
                .context("Failed to create Audience window")?,
        );

        // Initialize shared wgpu device using the first window surface
        let probe_surface = instance
            .create_surface(Arc::clone(&audience_win))
            .context("Failed to create initial wgpu surface")?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: Some(&probe_surface),
            force_fallback_adapter: false,
        }))
        .ok_or_else(|| anyhow!("No compatible GPU adapter found"))?;

        let surface_format = probe_surface
            .get_capabilities(&adapter)
            .formats
            .into_iter()
            .find(|f| f.is_srgb())
            .unwrap_or(wgpu::TextureFormat::Bgra8UnormSrgb);
        drop(probe_surface);

        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("beamplay-device"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default(),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
            },
            None,
        ))
        .context("Failed to request GPU device")?;

        let device = Arc::new(device);
        let queue = Arc::new(queue);

        let title_has_cjk = text_needs_cjk_font(&self.state.title);

        let audience_id = audience_win.id();
        let audience_host = WindowHost::new(
            WindowRole::Audience,
            Arc::clone(&audience_win),
            &instance,
            &adapter,
            &device,
            surface_format,
            false,
        )?;
        self.windows.insert(audience_id, audience_host);
        self.audience_id = Some(audience_id);

        if !self.config.single_window {
            let presenter_attrs = WindowAttributes::default()
                .with_title(format!("BeamPlay Presenter — {}", self.state.title))
                .with_inner_size(LogicalSize::new(1280.0, 780.0));
            let presenter_win = Arc::new(
                event_loop
                    .create_window(presenter_attrs)
                    .context("Failed to create Presenter window")?,
            );
            let presenter_id = presenter_win.id();
            let presenter_host = WindowHost::new(
                WindowRole::Presenter,
                Arc::clone(&presenter_win),
                &instance,
                &adapter,
                &device,
                surface_format,
                title_has_cjk,
            )?;
            self.windows.insert(presenter_id, presenter_host);
            self.presenter_id = Some(presenter_id);

            // If an external display is connected, auto-fullscreen Audience onto it!
            if monitors.len() > 1 {
                if let Some(m) = monitors.get(secondary_idx) {
                    audience_win.set_fullscreen(Some(Fullscreen::Borderless(Some(m.clone()))));
                    self.state.audience_fullscreen = true;
                }
                if let Some(m) = monitors.get(primary_idx) {
                    let pos = m.position();
                    presenter_win.set_outer_position(winit::dpi::PhysicalPosition::new(
                        pos.x + 60,
                        pos.y + 60,
                    ));
                }
            } else {
                // Single display: focus presenter so shortcuts & controls are front-and-center
                presenter_win.focus_window();
            }
        }

        self.gpu = Some(GpuState { device, queue });

        self.schedule_prerender();
        if self.state.notes_layout.has_notes() {
            self.pdf_worker
                .request_notes_extraction(self.state.notes_layout);
        }
        self.on_slide_entered();
        Ok(())
    }

    fn initial_audience_slide_width(&self) -> u32 {
        let (pw, ph) = self.state.current_page_size();
        let aspect = self.state.notes_layout.content_aspect(pw, ph).max(0.1);
        if let Some(aud_id) = self.audience_id {
            if let Some(host) = self.windows.get(&aud_id) {
                let cw = host.surface_config.width.max(1) as f32;
                let ch = host.surface_config.height.max(1) as f32;
                let fitted_w = if cw / ch > aspect { ch * aspect } else { cw };
                return (fitted_w.round() as u32).clamp(320, 3840);
            }
        }
        1920
    }

    fn presenter_uses_dedicated_render(&self) -> bool {
        !self.config.single_window
            && self.presenter_render_width > 0
            && self.presenter_render_width.abs_diff(self.audience_render_width) > 24
    }

    fn invalidate_all_pdf_caches(&mut self) {
        self.audience_cache.clear();
        self.presenter_cache.clear();
        self.notes_cache.clear();
        self.thumb_cache.clear();
        for host in self.windows.values_mut() {
            host.clear_all_pdf_textures();
        }
        self.audience_generation = self.audience_generation.wrapping_add(1);
        self.presenter_generation = self.presenter_generation.wrapping_add(1);
        self.notes_generation = self.notes_generation.wrapping_add(1);
        self.thumb_generation = self.thumb_generation.wrapping_add(1);
        self.pdf_worker.cancel_kind(RenderKind::Audience);
        self.pdf_worker.cancel_kind(RenderKind::Presenter);
        self.pdf_worker.cancel_kind(RenderKind::NotesPage);
        self.pdf_worker.cancel_kind(RenderKind::Thumbnail);
        self.rendered_layout = self.state.notes_layout;
    }

    fn schedule_prerender(&mut self) {
        if self.rendered_layout != self.state.notes_layout {
            self.invalidate_all_pdf_caches();
        }
        if self.audience_render_width == 0 {
            self.audience_render_width = self.initial_audience_slide_width();
        }

        let cur = self.state.current_page;
        let total = self.state.total_pages;
        let content_uv = self.state.notes_layout.content_uv();

        // 1. Audience 1:1 native-PPI slide pages: current, +1, -1, +2
        // Promote cached entries (current last so it stays #1 MRU and is never evicted).
        let aud_offsets: [isize; 4] = [0, 1, -1, 2];
        for (idx, off) in aud_offsets.iter().enumerate() {
            let p = cur as isize + off;
            if p >= 0 && (p as usize) < total {
                let page = p as usize;
                if self.audience_cache.contains(&page) {
                    self.audience_cache.promote(&page);
                } else {
                    self.pdf_worker.request(
                        page,
                        self.audience_render_width,
                        content_uv,
                        RenderKind::Audience,
                        idx == 0,
                        self.audience_generation,
                    );
                }
            }
        }
        self.audience_cache.promote(&cur);

        // 2. Presenter 1:1 native-PPI slide pages (only when Presenter size differs from Audience)
        if self.presenter_uses_dedicated_render() {
            let pres_offsets: [isize; 3] = [0, 1, -1];
            for (idx, off) in pres_offsets.iter().enumerate() {
                let p = cur as isize + off;
                if p >= 0 && (p as usize) < total {
                    let page = p as usize;
                    if self.presenter_cache.contains(&page) {
                        self.presenter_cache.promote(&page);
                    } else {
                        self.pdf_worker.request(
                            page,
                            self.presenter_render_width,
                            content_uv,
                            RenderKind::Presenter,
                            idx == 0,
                            self.presenter_generation,
                        );
                    }
                }
            }
            self.presenter_cache.promote(&cur);
        }

        // 3. Presenter raw PDF notes page (only when NotesViewMode::PdfPage is active)
        if !self.config.single_window
            && self.state.notes_view_mode == NotesViewMode::PdfPage
            && self.notes_render_width > 0
        {
            if let Some(notes_uv) = self.state.notes_layout.notes_uv() {
                for (idx, off) in [0isize, 1].iter().enumerate() {
                    let p = cur as isize + off;
                    if p >= 0 && (p as usize) < total {
                        let page = p as usize;
                        if self.notes_cache.contains(&page) {
                            self.notes_cache.promote(&page);
                        } else {
                            self.pdf_worker.request(
                                page,
                                self.notes_render_width,
                                notes_uv,
                                RenderKind::NotesPage,
                                idx == 0,
                                self.notes_generation,
                            );
                        }
                    }
                }
                self.notes_cache.promote(&cur);
            }
        }

        // 4. Cropped slide thumbnails at 1:1 native display PPI
        if !self.config.single_window && self.thumb_render_width > 0 {
            for page in pages_around(cur, total) {
                if !self.thumb_cache.contains_key(&page) {
                    self.pdf_worker.request(
                        page,
                        self.thumb_render_width,
                        content_uv,
                        RenderKind::Thumbnail,
                        false,
                        self.thumb_generation,
                    );
                }
            }
        }
    }

    /// Re-render Audience or Presenter slides in-place whenever their exact displayed physical
    /// pixel width changes, keeping both views at crisp 1:1 native Retina PPI without blank flashes.
    fn sync_slide_ppi(&mut self, role: WindowRole, desired_phys_w: Option<u32>, dragging: bool) {
        if dragging {
            return;
        }
        let Some(target) = desired_phys_w else {
            return;
        };
        let target = target.clamp(256, 3840);
        let content_uv = self.state.notes_layout.content_uv();
        let cur = self.state.current_page;
        let total = self.state.total_pages;

        match role {
            WindowRole::Audience => {
                if self.audience_render_width != 0 && target.abs_diff(self.audience_render_width) < 4
                {
                    return;
                }
                let was_pres_dedicated = self.presenter_uses_dedicated_render();
                self.audience_render_width = target;
                let now_pres_dedicated = self.presenter_uses_dedicated_render();
                self.audience_generation = self.audience_generation.wrapping_add(1);
                self.audience_cache.clear();
                self.pdf_worker.cancel_kind(RenderKind::Audience);

                for (idx, off) in [0isize, 1, -1, 2].iter().enumerate() {
                    let p = cur as isize + off;
                    if p >= 0 && (p as usize) < total {
                        self.pdf_worker.request(
                            p as usize,
                            self.audience_render_width,
                            content_uv,
                            RenderKind::Audience,
                            idx == 0,
                            self.audience_generation,
                        );
                    }
                }

                // If Audience resize changed whether Presenter needs its own 1:1 renders, sync Presenter too.
                if now_pres_dedicated && !was_pres_dedicated {
                    self.presenter_generation = self.presenter_generation.wrapping_add(1);
                    self.presenter_cache.clear();
                    self.pdf_worker.cancel_kind(RenderKind::Presenter);
                    for (idx, off) in [0isize, 1, -1].iter().enumerate() {
                        let p = cur as isize + off;
                        if p >= 0 && (p as usize) < total {
                            self.pdf_worker.request(
                                p as usize,
                                self.presenter_render_width,
                                content_uv,
                                RenderKind::Presenter,
                                idx == 0,
                                self.presenter_generation,
                            );
                        }
                    }
                } else if !now_pres_dedicated && was_pres_dedicated {
                    self.presenter_generation = self.presenter_generation.wrapping_add(1);
                    self.presenter_cache.clear();
                    self.pdf_worker.cancel_kind(RenderKind::Presenter);
                }
            }
            WindowRole::Presenter => {
                if self.presenter_render_width != 0
                    && target.abs_diff(self.presenter_render_width) < 4
                {
                    return;
                }
                let was_dedicated = self.presenter_uses_dedicated_render();
                self.presenter_render_width = target;
                let now_dedicated = self.presenter_uses_dedicated_render();

                if now_dedicated {
                    self.presenter_generation = self.presenter_generation.wrapping_add(1);
                    self.presenter_cache.clear();
                    self.pdf_worker.cancel_kind(RenderKind::Presenter);

                    for (idx, off) in [0isize, 1, -1].iter().enumerate() {
                        let p = cur as isize + off;
                        if p >= 0 && (p as usize) < total {
                            self.pdf_worker.request(
                                p as usize,
                                self.presenter_render_width,
                                content_uv,
                                RenderKind::Presenter,
                                idx == 0,
                                self.presenter_generation,
                            );
                        }
                    }
                } else if was_dedicated {
                    // Presenter width now matches Audience — share Audience textures directly.
                    self.presenter_generation = self.presenter_generation.wrapping_add(1);
                    self.presenter_cache.clear();
                    self.pdf_worker.cancel_kind(RenderKind::Presenter);
                    if let (Some(gpu), Some(pres_id)) = (self.gpu.as_ref(), self.presenter_id) {
                        if let Some(pres_host) = self.windows.get_mut(&pres_id) {
                            for (&page, img) in self.audience_cache.iter() {
                                pres_host.register_slide_page(&gpu.device, page, img);
                            }
                        }
                    }
                }
            }
        }
    }

    fn sync_notes_ppi(&mut self, desired_phys_w: Option<u32>, dragging: bool) {
        if self.config.single_window
            || dragging
            || self.state.notes_view_mode != NotesViewMode::PdfPage
        {
            return;
        }
        let Some(notes_uv) = self.state.notes_layout.notes_uv() else {
            return;
        };
        let Some(target) = desired_phys_w else {
            return;
        };
        let target = target.clamp(320, 3840);
        if self.notes_render_width != 0 && target.abs_diff(self.notes_render_width) < 4 {
            // Ensure current page is requested even if width didn't change (e.g. just switched to PDF mode)
            if !self.notes_cache.contains(&self.state.current_page) {
                self.pdf_worker.request(
                    self.state.current_page,
                    self.notes_render_width,
                    notes_uv,
                    RenderKind::NotesPage,
                    true,
                    self.notes_generation,
                );
            }
            return;
        }

        self.notes_render_width = target;
        self.notes_generation = self.notes_generation.wrapping_add(1);
        self.notes_cache.clear();
        self.pdf_worker.cancel_kind(RenderKind::NotesPage);

        let cur = self.state.current_page;
        let total = self.state.total_pages;
        for (idx, off) in [0isize, 1].iter().enumerate() {
            let p = cur as isize + off;
            if p >= 0 && (p as usize) < total {
                self.pdf_worker.request(
                    p as usize,
                    self.notes_render_width,
                    notes_uv,
                    RenderKind::NotesPage,
                    idx == 0,
                    self.notes_generation,
                );
            }
        }
    }

    /// Re-render thumbnails in-place whenever the displayed filmstrip/grid thumbnail size changes,
    /// keeping every thumbnail at uniform 1:1 native display PPI without clearing existing textures.
    fn sync_thumbnail_ppi(&mut self, desired_phys_w: Option<u32>, dragging: bool) {
        if self.config.single_window || dragging {
            return;
        }
        let Some(target) = desired_phys_w else {
            return;
        };
        if target == self.thumb_render_width {
            return;
        }

        self.thumb_render_width = target;
        self.thumb_generation = self.thumb_generation.wrapping_add(1);
        self.pdf_worker.cancel_kind(RenderKind::Thumbnail);

        let cur = self.state.current_page;
        let total = self.state.total_pages;
        let content_uv = self.state.notes_layout.content_uv();
        for page in pages_around(cur, total) {
            self.pdf_worker.request(
                page,
                self.thumb_render_width,
                content_uv,
                RenderKind::Thumbnail,
                false,
                self.thumb_generation,
            );
        }
    }

    /// Returns `(audience_needs_redraw, presenter_needs_redraw)`.
    fn ingest_rendered_pages(&mut self) -> (bool, bool) {
        let completed = self.pdf_worker.poll_completed();
        if completed.is_empty() {
            return (false, false);
        }
        let Some(gpu) = self.gpu.as_ref() else {
            return (false, false);
        };

        let mut audience_dirty = false;
        let mut presenter_dirty = false;
        let presenter_dedicated = self.presenter_uses_dedicated_render();

        for output in completed {
            match output {
                WorkerOutput::Notes(notes) => {
                    log::info!("Extracted speaker notes text for {} slide(s)", notes.len());
                    let has_cjk = notes.values().any(|blocks| {
                        blocks.iter().any(|b| {
                            b.spans().iter().any(|s| text_needs_cjk_font(&s.text))
                        })
                    });
                    if has_cjk {
                        if let Some(pres_id) = self.presenter_id {
                            if let Some(host) = self.windows.get_mut(&pres_id) {
                                host.ensure_cjk_fonts();
                            }
                        }
                    }
                    self.state.notes_text = notes;
                    presenter_dirty = true;
                }
                WorkerOutput::TextLayout { page, layout } => {
                    self.state.page_text_layouts.insert(page, layout);
                    if page == self.state.current_page {
                        audience_dirty = true;
                        presenter_dirty = true;
                    }
                }
                WorkerOutput::PageFailed { .. } => {}
                WorkerOutput::Page(item) => {
                    // Drop stale results from superseded render generations
                    let stale = match item.kind {
                        RenderKind::Audience => item.generation != self.audience_generation,
                        RenderKind::Presenter => item.generation != self.presenter_generation,
                        RenderKind::NotesPage => item.generation != self.notes_generation,
                        RenderKind::Thumbnail => item.generation != self.thumb_generation,
                    };
                    if stale {
                        continue;
                    }
                    let cur_page = self.state.current_page;
                    match item.kind {
                        RenderKind::Audience => {
                            let img = create_rgba_texture(
                                &gpu.device,
                                &gpu.queue,
                                &format!("pdf-audience-{}", item.page),
                                item.width,
                                item.height,
                                &item.rgba,
                            );
                            if let Some(aud_id) = self.audience_id {
                                if let Some(host) = self.windows.get_mut(&aud_id) {
                                    host.register_slide_page(&gpu.device, item.page, &img);
                                }
                            }
                            // Also populate Presenter if sharing or as an instant fallback until
                            // Presenter's dedicated 1:1 render arrives (~3ms).
                            if !presenter_dedicated || !self.presenter_cache.contains(&item.page) {
                                if let Some(pres_id) = self.presenter_id {
                                    if let Some(host) = self.windows.get_mut(&pres_id) {
                                        host.register_slide_page(&gpu.device, item.page, &img);
                                    }
                                }
                                if item.page == cur_page {
                                    presenter_dirty = true;
                                }
                            }
                            if let Some(evicted_page) = insert_lru_protecting_current(
                                &mut self.audience_cache,
                                item.page,
                                img,
                                cur_page,
                            ) {
                                if evicted_page != cur_page {
                                    if let Some(aud_id) = self.audience_id {
                                        if let Some(host) = self.windows.get_mut(&aud_id) {
                                            host.free_slide_page(evicted_page);
                                        }
                                    }
                                    if !self.presenter_cache.contains(&evicted_page) {
                                        if let Some(pres_id) = self.presenter_id {
                                            if let Some(host) = self.windows.get_mut(&pres_id) {
                                                host.free_slide_page(evicted_page);
                                            }
                                        }
                                    }
                                }
                            }
                            if item.page == cur_page {
                                audience_dirty = true;
                            }
                        }
                        RenderKind::Presenter => {
                            let img = create_rgba_texture(
                                &gpu.device,
                                &gpu.queue,
                                &format!("pdf-presenter-{}", item.page),
                                item.width,
                                item.height,
                                &item.rgba,
                            );
                            if let Some(pres_id) = self.presenter_id {
                                if let Some(host) = self.windows.get_mut(&pres_id) {
                                    host.register_slide_page(&gpu.device, item.page, &img);
                                }
                            }
                            if let Some(evicted_page) = insert_lru_protecting_current(
                                &mut self.presenter_cache,
                                item.page,
                                img,
                                cur_page,
                            ) {
                                if evicted_page != cur_page {
                                    if let Some(pres_id) = self.presenter_id {
                                        if let Some(host) = self.windows.get_mut(&pres_id) {
                                            if let Some(aud_img) =
                                                self.audience_cache.peek(&evicted_page)
                                            {
                                                host.register_slide_page(
                                                    &gpu.device,
                                                    evicted_page,
                                                    aud_img,
                                                );
                                            } else {
                                                host.free_slide_page(evicted_page);
                                            }
                                        }
                                    }
                                }
                            }
                            if item.page == cur_page {
                                presenter_dirty = true;
                            }
                        }
                        RenderKind::NotesPage => {
                            let img = create_rgba_texture(
                                &gpu.device,
                                &gpu.queue,
                                &format!("pdf-notes-{}", item.page),
                                item.width,
                                item.height,
                                &item.rgba,
                            );
                            if let Some(pres_id) = self.presenter_id {
                                if let Some(host) = self.windows.get_mut(&pres_id) {
                                    host.register_notes_page(&gpu.device, item.page, &img);
                                }
                            }
                            if let Some(evicted_page) = insert_lru_protecting_current(
                                &mut self.notes_cache,
                                item.page,
                                img,
                                cur_page,
                            ) {
                                if evicted_page != cur_page {
                                    if let Some(pres_id) = self.presenter_id {
                                        if let Some(host) = self.windows.get_mut(&pres_id) {
                                            host.free_notes_page(evicted_page);
                                        }
                                    }
                                }
                            }
                            if item.page == cur_page {
                                presenter_dirty = true;
                            }
                        }
                        RenderKind::Thumbnail => {
                            let img = create_rgba_texture(
                                &gpu.device,
                                &gpu.queue,
                                &format!("pdf-thumb-{}", item.page),
                                item.width,
                                item.height,
                                &item.rgba,
                            );
                            if let Some(pres_id) = self.presenter_id {
                                if let Some(host) = self.windows.get_mut(&pres_id) {
                                    host.register_thumbnail(&gpu.device, item.page, &img);
                                }
                            }
                            self.thumb_cache.insert(item.page, img);
                            presenter_dirty = true;
                        }
                    }
                }
            }
        }
        (audience_dirty, presenter_dirty)
    }

    fn update_video_frames(&mut self, sync_telemetry: bool) -> bool {
        if self.video_slots.is_empty() {
            return false;
        }
        let Some(gpu) = self.gpu.as_ref() else {
            return false;
        };

        let multi = self.video_slots.len() > 1;
        let (max_w, max_h) = if multi { (1280, 720) } else { (1920, 1080) };
        let mut any_frame_updated = false;

        for (&idx, slot) in self.video_slots.iter_mut() {
            let mut frame_updated = false;
            if let Some((w, h, rgba)) = slot.player.render_if_updated(max_w, max_h) {
                frame_updated = true;
                any_frame_updated = true;
                let needs_recreate = match &slot.image {
                    Some(img) => img.width != w || img.height != h,
                    None => true,
                };

                if needs_recreate {
                    let img = create_rgba_texture(
                        &gpu.device,
                        &gpu.queue,
                        &format!("beamplay-video-{idx}"),
                        w,
                        h,
                        rgba,
                    );
                    for host in self.windows.values_mut() {
                        host.register_video_slot(&gpu.device, idx, &img);
                    }
                    slot.image = Some(img);
                } else if let Some(img) = &slot.image {
                    gpu.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &img.texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        rgba,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(4 * w),
                            rows_per_image: Some(h),
                        },
                        wgpu::Extent3d {
                            width: w,
                            height: h,
                            depth_or_array_layers: 1,
                        },
                    );
                }
            }

            if frame_updated || sync_telemetry {
                let entry = self.state.video_slots.entry(idx).or_default();
                entry.loaded = true;
                entry.paused = slot.player.is_paused();
                entry.position = slot.player.position();
                entry.duration = slot.player.duration();
                entry.muted = slot.player.is_muted();
                entry.volume = slot.player.volume();
                entry.speed = slot.player.speed();
            }
        }
        any_frame_updated
    }

    fn stop_all_videos(&mut self) {
        for (_, mut slot) in self.video_slots.drain() {
            slot.player.stop();
        }
        for host in self.windows.values_mut() {
            host.clear_video_slots();
        }
        self.state.video_slots.clear();
        self.state.focused_video = None;
    }

    fn on_slide_entered(&mut self) {
        self.stop_all_videos();

        // Auto-start any Beamer video annotations marked `autostart` on this slide
        let auto_indices: Vec<usize> = self
            .state
            .current_videos()
            .iter()
            .enumerate()
            .filter(|(_, v)| v.autostart)
            .map(|(i, _)| i)
            .collect();
        for idx in auto_indices {
            self.play_or_toggle_video(idx);
        }
    }

    fn ensure_video_loaded(&mut self, index: usize, autoplay: bool) -> bool {
        if self.video_slots.contains_key(&index) {
            return true;
        }
        let Some(vid) = self.state.current_videos().get(index).cloned() else {
            return false;
        };

        let mpv_proxy = self.proxy.clone();
        let mut player = match MpvPlayer::new(move || {
            let _ = mpv_proxy.send_event(AppEvent::VideoFrameReady);
        }) {
            Ok(p) => p,
            Err(e) => {
                log::error!("libmpv unavailable: {e}");
                self.state
                    .show_toast("libmpv not found — run `brew install mpv`");
                return false;
            }
        };

        // Apply any pre-selected speed/volume/mute/loop state set before the video was first played
        let pre = self.state.video_slots.get(&index).cloned();
        let initial_loop = pre.as_ref().map(|s| s.looping).unwrap_or(vid.loop_video);
        if let Err(e) = player.load(&vid.path, autoplay, initial_loop) {
            log::error!("Failed to load video: {e}");
            self.state.show_toast(format!("Video error: {e}"));
            return false;
        }
        let initial_muted = pre.as_ref().map(|s| s.muted).unwrap_or(true);
        let initial_vol = pre.as_ref().map(|s| s.volume).unwrap_or(80.0);
        let initial_speed = pre.as_ref().map(|s| s.speed).unwrap_or(1.0);
        player.set_muted(initial_muted);
        player.set_volume(initial_vol);
        player.set_speed(initial_speed);

        self.video_slots.insert(
            index,
            ActiveVideoSlot {
                player,
                image: None,
            },
        );
        self.state.video_slots.insert(
            index,
            VideoSlotStatus {
                loaded: true,
                paused: !autoplay,
                position: 0.0,
                duration: 0.0,
                muted: initial_muted,
                volume: initial_vol,
                speed: initial_speed,
                looping: initial_loop,
            },
        );
        true
    }

    fn play_or_toggle_video(&mut self, index: usize) {
        self.state.focused_video = Some(index);
        if let Some(slot) = self.video_slots.get_mut(&index) {
            slot.player.toggle_pause();
            if let Some(st) = self.state.video_slots.get_mut(&index) {
                st.paused = slot.player.is_paused();
            }
            return;
        }
        self.ensure_video_loaded(index, true);
    }

    fn toggle_all_videos(&mut self) {
        let count = self.state.current_videos().len();
        if count == 0 {
            return;
        }
        if self.state.any_video_playing() {
            for (&idx, slot) in self.video_slots.iter_mut() {
                slot.player.set_paused(true);
                if let Some(st) = self.state.video_slots.get_mut(&idx) {
                    st.paused = true;
                }
            }
        } else {
            for idx in 0..count {
                if let Some(slot) = self.video_slots.get_mut(&idx) {
                    if slot.player.is_eof_reached() {
                        slot.player.seek_absolute(0.0);
                    }
                    slot.player.set_paused(false);
                    if let Some(st) = self.state.video_slots.get_mut(&idx) {
                        st.paused = false;
                    }
                } else {
                    self.ensure_video_loaded(idx, true);
                }
            }
            if self.state.focused_video.is_none() {
                self.state.focused_video = Some(0);
            }
        }
    }

    fn apply_actions(&mut self, event_loop: &ActiveEventLoop, actions: Vec<UiAction>) {
        let mut page_changed = false;

        for action in actions {
            match action {
                UiAction::Quit => {
                    event_loop.exit();
                    return;
                }
                UiAction::NextPage => {
                    if self.state.next_page() {
                        page_changed = true;
                    }
                }
                UiAction::PrevPage => {
                    if self.state.prev_page() {
                        page_changed = true;
                    }
                }
                UiAction::GotoPage(p) => {
                    if self.state.goto_page(p) {
                        page_changed = true;
                    }
                }
                UiAction::OpenUri(uri) => {
                    open_external_uri(&uri);
                }
                UiAction::ToggleOverview => {
                    self.state.overview_open = !self.state.overview_open;
                    self.state.help_open = false;
                    self.schedule_prerender();
                }
                UiAction::ToggleHelp => {
                    self.state.help_open = !self.state.help_open;
                }
                UiAction::CycleNotesLayout => {
                    let next = self.state.notes_layout.cycle();
                    self.state.notes_layout = next;
                    self.state.notes_text.clear();
                    if self.state.notes_layout.has_notes() {
                        self.pdf_worker
                            .request_notes_extraction(self.state.notes_layout);
                    }
                    self.schedule_prerender();
                }
                UiAction::SetNotesLayout(layout) => {
                    if self.state.notes_layout != layout {
                        self.state.notes_layout = layout;
                        self.state.notes_text.clear();
                        if self.state.notes_layout.has_notes() {
                            self.pdf_worker
                                .request_notes_extraction(self.state.notes_layout);
                        }
                        self.schedule_prerender();
                    }
                }
                UiAction::SetNotesViewMode(mode) => {
                    self.state.notes_view_mode = mode;
                }
                UiAction::ToggleBlackout => {
                    self.state.overlay = if self.state.overlay == ScreenOverlay::Black {
                        ScreenOverlay::None
                    } else {
                        ScreenOverlay::Black
                    };
                }
                UiAction::ToggleWhiteout => {
                    self.state.overlay = if self.state.overlay == ScreenOverlay::White {
                        ScreenOverlay::None
                    } else {
                        ScreenOverlay::White
                    };
                }
                UiAction::SetPointerTool(tool) => {
                    self.state.pointer_tool = tool;
                    if tool != PointerTool::Laser {
                        self.state.laser_pos = None;
                    }
                }
                UiAction::SetPenColor(rgb) => {
                    self.state.pen_color = rgb;
                }
                UiAction::SetPenWidth(w) => {
                    self.state.pen_width = w;
                }
                UiAction::UndoStroke => {
                    self.state.undo_last_stroke();
                }
                UiAction::ClearStrokes => {
                    self.state.clear_current_strokes();
                    self.state.clear_text_selections();
                }
                UiAction::EraseAt(pt) => {
                    self.state.erase_strokes_near(pt, 0.028);
                }
                UiAction::StartTextSelection { anchor, additive } => {
                    if !additive {
                        self.state.text_selections.clear();
                    }
                    self.state.active_selection_anchor = Some(anchor);
                    self.state.text_selections.push(TextSelection {
                        start: anchor,
                        end: anchor,
                    });
                }
                UiAction::UpdateTextSelection { focus } => {
                    if let Some(anchor) = self.state.active_selection_anchor {
                        if let Some(last) = self.state.text_selections.last_mut() {
                            last.start = anchor;
                            last.end = focus;
                        } else {
                            self.state.text_selections.push(TextSelection {
                                start: anchor,
                                end: focus,
                            });
                        }
                    }
                }
                UiAction::SelectTextRange {
                    start,
                    end,
                    additive,
                } => {
                    if !additive {
                        self.state.text_selections.clear();
                    }
                    self.state.active_selection_anchor = None;
                    self.state.text_selections.push(TextSelection { start, end });
                }
                UiAction::ClearTextSelection => {
                    self.state.clear_text_selections();
                }
                UiAction::ToggleTimer => {
                    self.state.timer.toggle();
                }
                UiAction::ResetTimer => {
                    self.state.timer.reset();
                }
                UiAction::ToggleFullscreen => {
                    self.toggle_audience_fullscreen(event_loop);
                }
                UiAction::SwapMonitors => {
                    self.swap_monitors(event_loop);
                }
                UiAction::PlayOrToggleVideo(idx) => {
                    self.play_or_toggle_video(idx);
                }
                UiAction::ToggleFocusedVideoPause => {
                    if !self.state.current_videos().is_empty() {
                        let idx = self.state.focused_video.unwrap_or(0);
                        self.play_or_toggle_video(idx);
                    }
                }
                UiAction::ToggleAllVideos => {
                    self.toggle_all_videos();
                }
                UiAction::SeekVideoAbsolute { index, seconds } => {
                    self.state.focused_video = Some(index);
                    if let Some(slot) = self.video_slots.get_mut(&index) {
                        slot.player.seek_absolute(seconds);
                        if let Some(st) = self.state.video_slots.get_mut(&index) {
                            st.position = seconds;
                        }
                    }
                }
                UiAction::SeekFocusedVideoRelative(delta) => {
                    let idx = self.state.focused_video.unwrap_or(0);
                    if let Some(slot) = self.video_slots.get_mut(&idx) {
                        slot.player.seek_relative(delta);
                    }
                }
                UiAction::ToggleVideoMute(idx) => {
                    self.state.focused_video = Some(idx);
                    let entry = self.state.video_slots.entry(idx).or_default();
                    let next = !entry.muted;
                    entry.muted = next;
                    if !next && entry.volume <= 1.0 {
                        entry.volume = 80.0;
                    }
                    if let Some(slot) = self.video_slots.get_mut(&idx) {
                        slot.player.set_muted(next);
                        if !next {
                            slot.player.set_volume(entry.volume);
                        }
                    }
                }
                UiAction::SetVideoVolume { index, volume } => {
                    self.state.focused_video = Some(index);
                    let vol = volume.clamp(0.0, 100.0);
                    let muted = vol <= 0.5;
                    let entry = self.state.video_slots.entry(index).or_default();
                    entry.volume = vol;
                    entry.muted = muted;
                    if let Some(slot) = self.video_slots.get_mut(&index) {
                        slot.player.set_volume(vol);
                        slot.player.set_muted(muted);
                    }
                }
                UiAction::SetVideoSpeed { index, speed } => {
                    self.state.focused_video = Some(index);
                    let spd = speed.clamp(0.25, 4.0);
                    let entry = self.state.video_slots.entry(index).or_default();
                    entry.speed = spd;
                    if let Some(slot) = self.video_slots.get_mut(&index) {
                        slot.player.set_speed(spd);
                    }
                }
                UiAction::StepFocusedVideoSpeed(delta) => {
                    if !self.state.current_videos().is_empty() {
                        let idx = self.state.focused_video.unwrap_or(0);
                        let cur = self
                            .state
                            .video_slots
                            .get(&idx)
                            .map(|s| s.speed)
                            .unwrap_or(1.0);
                        let next = step_video_speed(cur, delta);
                        let entry = self.state.video_slots.entry(idx).or_default();
                        entry.speed = next;
                        if let Some(slot) = self.video_slots.get_mut(&idx) {
                            slot.player.set_speed(next);
                        }
                    }
                }
                UiAction::ToggleVideoLoop(idx) => {
                    self.state.focused_video = Some(idx);
                    let next = !self
                        .state
                        .video_slots
                        .get(&idx)
                        .map(|s| s.looping)
                        .unwrap_or(false);
                    let entry = self.state.video_slots.entry(idx).or_default();
                    entry.looping = next;
                    if let Some(slot) = self.video_slots.get_mut(&idx) {
                        slot.player.set_loop(next);
                    }
                }
                UiAction::UpdateLaser(pos) => {
                    self.state.laser_pos = pos;
                }
                UiAction::StartStroke(pt) => {
                    let is_hl = self.state.pointer_tool == PointerTool::Highlighter;
                    let [r, g, b] = self.state.pen_color;
                    let alpha = if is_hl { 96 } else { 240 };
                    let width = if is_hl {
                        self.state.pen_width * 3.4
                    } else {
                        self.state.pen_width
                    };
                    self.state
                        .strokes
                        .entry(self.state.current_page)
                        .or_default()
                        .push(PenStroke {
                            color: [r, g, b, alpha],
                            width,
                            points: vec![pt],
                        });
                }
                UiAction::AppendStroke(pt) => {
                    if let Some(list) = self.state.strokes.get_mut(&self.state.current_page) {
                        if let Some(last) = list.last_mut() {
                            last.points.push(pt);
                        }
                    }
                }
            }
        }

        if page_changed {
            self.on_slide_entered();
            self.schedule_prerender();
        }
        self.request_redraw_all();
    }

    fn toggle_audience_fullscreen(&mut self, event_loop: &ActiveEventLoop) {
        let Some(aud_id) = self.audience_id else {
            return;
        };
        let Some(host) = self.windows.get(&aud_id) else {
            return;
        };

        if host.window.fullscreen().is_some() {
            host.window.set_fullscreen(None);
            self.state.audience_fullscreen = false;
        } else {
            let monitors: Vec<MonitorHandle> = event_loop.available_monitors().collect();
            let target = monitors
                .get(self.state.audience_monitor_idx)
                .cloned()
                .or_else(|| host.window.current_monitor());
            host.window.set_fullscreen(Some(Fullscreen::Borderless(target)));
            self.state.audience_fullscreen = true;
        }
    }

    fn swap_monitors(&mut self, event_loop: &ActiveEventLoop) {
        let monitors: Vec<MonitorHandle> = event_loop.available_monitors().collect();
        self.state.monitor_count = monitors.len().max(1);
        if monitors.len() < 2 {
            return;
        }

        std::mem::swap(
            &mut self.state.audience_monitor_idx,
            &mut self.state.presenter_monitor_idx,
        );

        let aud_mon = monitors.get(self.state.audience_monitor_idx).cloned();
        let pres_mon = monitors.get(self.state.presenter_monitor_idx).cloned();

        if let (Some(aud_id), Some(m)) = (self.audience_id, aud_mon) {
            if let Some(host) = self.windows.get(&aud_id) {
                if self.state.audience_fullscreen {
                    host.window.set_fullscreen(None);
                    host.window
                        .set_fullscreen(Some(Fullscreen::Borderless(Some(m))));
                } else {
                    let pos = m.position();
                    host.window.set_outer_position(winit::dpi::PhysicalPosition::new(
                        pos.x + 40,
                        pos.y + 40,
                    ));
                }
            }
        }

        if let (Some(pres_id), Some(m)) = (self.presenter_id, pres_mon) {
            if let Some(host) = self.windows.get(&pres_id) {
                let pos = m.position();
                host.window.set_outer_position(winit::dpi::PhysicalPosition::new(
                    pos.x + 60,
                    pos.y + 60,
                ));
            }
        }
    }

    fn handle_key(&mut self, event_loop: &ActiveEventLoop, key_event: &KeyEvent) {
        if key_event.state != ElementState::Pressed {
            return;
        }

        let mut actions = Vec::new();
        match &key_event.logical_key {
            Key::Named(NamedKey::ArrowRight)
            | Key::Named(NamedKey::ArrowDown)
            | Key::Named(NamedKey::PageDown)
            | Key::Named(NamedKey::Space)
            | Key::Named(NamedKey::Enter) => actions.push(UiAction::NextPage),

            Key::Named(NamedKey::ArrowLeft)
            | Key::Named(NamedKey::ArrowUp)
            | Key::Named(NamedKey::PageUp)
            | Key::Named(NamedKey::Backspace) => actions.push(UiAction::PrevPage),

            Key::Named(NamedKey::Home) => actions.push(UiAction::GotoPage(0)),
            Key::Named(NamedKey::End) => {
                actions.push(UiAction::GotoPage(self.state.total_pages.saturating_sub(1)))
            }
            Key::Named(NamedKey::Tab) => actions.push(UiAction::ToggleOverview),
            Key::Named(NamedKey::Escape) => {
                if self.state.help_open {
                    self.state.help_open = false;
                } else if self.state.overview_open {
                    self.state.overview_open = false;
                } else if self.state.overlay != ScreenOverlay::None {
                    self.state.overlay = ScreenOverlay::None;
                } else if !self.state.text_selections.is_empty() {
                    self.state.clear_text_selections();
                } else if self.state.pointer_tool != PointerTool::None {
                    self.state.pointer_tool = PointerTool::None;
                    self.state.laser_pos = None;
                } else if self.state.audience_fullscreen {
                    actions.push(UiAction::ToggleFullscreen);
                }
                self.request_redraw_all();
            }

            Key::Character(s) => match s.to_ascii_lowercase().as_str() {
                "j" => actions.push(UiAction::NextPage),
                "k" => actions.push(UiAction::PrevPage),
                "v" => {
                    if self.modifiers.shift_key() {
                        actions.push(UiAction::ToggleAllVideos);
                    } else {
                        actions.push(UiAction::ToggleFocusedVideoPause);
                    }
                }
                "[" => actions.push(UiAction::SeekFocusedVideoRelative(-5.0)),
                "]" => actions.push(UiAction::SeekFocusedVideoRelative(5.0)),
                "-" => actions.push(UiAction::StepFocusedVideoSpeed(-1)),
                "=" | "+" => actions.push(UiAction::StepFocusedVideoSpeed(1)),
                "m" => {
                    let idx = self.state.focused_video.unwrap_or(0);
                    actions.push(UiAction::ToggleVideoMute(idx));
                }
                "o" => {
                    let idx = self.state.focused_video.unwrap_or(0);
                    actions.push(UiAction::ToggleVideoLoop(idx));
                }
                "n" => actions.push(UiAction::CycleNotesLayout),
                "e" => actions.push(UiAction::SetNotesViewMode(
                    self.state.notes_view_mode.toggle(),
                )),
                "f" => actions.push(UiAction::ToggleFullscreen),
                "s" => actions.push(UiAction::SwapMonitors),
                "b" => actions.push(UiAction::ToggleBlackout),
                "w" => actions.push(UiAction::ToggleWhiteout),
                "l" => {
                    let next = if self.state.pointer_tool == PointerTool::Laser {
                        PointerTool::None
                    } else {
                        PointerTool::Laser
                    };
                    actions.push(UiAction::SetPointerTool(next));
                }
                "p" => {
                    let next = if self.state.pointer_tool == PointerTool::Pen {
                        PointerTool::None
                    } else {
                        PointerTool::Pen
                    };
                    actions.push(UiAction::SetPointerTool(next));
                }
                "d" => {
                    let next = if self.state.pointer_tool == PointerTool::Highlighter {
                        PointerTool::None
                    } else {
                        PointerTool::Highlighter
                    };
                    actions.push(UiAction::SetPointerTool(next));
                }
                "x" => {
                    let next = if self.state.pointer_tool == PointerTool::Eraser {
                        PointerTool::None
                    } else {
                        PointerTool::Eraser
                    };
                    actions.push(UiAction::SetPointerTool(next));
                }
                "z" => actions.push(UiAction::UndoStroke),
                "c" => actions.push(UiAction::ClearStrokes),
                "g" => actions.push(UiAction::ToggleOverview),
                "t" => actions.push(UiAction::ToggleTimer),
                "r" => actions.push(UiAction::ResetTimer),
                "h" | "?" => actions.push(UiAction::ToggleHelp),
                "q" => {
                    event_loop.exit();
                    return;
                }
                _ => {}
            },
            _ => {}
        }

        if !actions.is_empty() {
            self.apply_actions(event_loop, actions);
        }
    }

    fn request_redraw_all(&self) {
        for host in self.windows.values() {
            host.window.request_redraw();
        }
    }

    fn request_redraw_presenter(&self) {
        if let Some(pres_id) = self.presenter_id {
            if let Some(host) = self.windows.get(&pres_id) {
                host.window.request_redraw();
            }
        }
    }

    fn request_redraw_audience(&self) {
        if let Some(aud_id) = self.audience_id {
            if let Some(host) = self.windows.get(&aud_id) {
                host.window.request_redraw();
            }
        }
    }

    fn render_window(&mut self, event_loop: &ActiveEventLoop, window_id: WindowId) {
        let (aud_dirty, pres_dirty) = self.ingest_rendered_pages();
        if aud_dirty && Some(window_id) != self.audience_id {
            self.request_redraw_audience();
        }
        if pres_dirty && Some(window_id) != self.presenter_id {
            self.request_redraw_presenter();
        }

        let Some(gpu) = self.gpu.as_ref() else {
            return;
        };
        let device = Arc::clone(&gpu.device);
        let queue = Arc::clone(&gpu.queue);

        // Self-healing guard: if the active slide texture is missing on this window, rebind from
        // cache immediately or ensure a high-priority render is queued so it can never get stuck.
        let cur_page = self.state.current_page;
        let mut need_rerender = false;
        if let Some(host) = self.windows.get_mut(&window_id) {
            if !host.slide_tex_ids.contains_key(&cur_page) {
                let cached_img = match host.role {
                    WindowRole::Presenter => self
                        .presenter_cache
                        .peek(&cur_page)
                        .or_else(|| self.audience_cache.peek(&cur_page)),
                    WindowRole::Audience => self.audience_cache.peek(&cur_page),
                };
                if let Some(img) = cached_img {
                    host.register_slide_page(&device, cur_page, img);
                } else {
                    need_rerender = true;
                }
            }
            if host.role == WindowRole::Presenter
                && self.state.notes_view_mode == NotesViewMode::PdfPage
                && !host.notes_tex_ids.contains_key(&cur_page)
            {
                if let Some(img) = self.notes_cache.peek(&cur_page) {
                    host.register_notes_page(&device, cur_page, img);
                }
            }
        }
        if need_rerender {
            self.schedule_prerender();
        }

        let mut actions = Vec::new();
        let ready_video_indices: HashMap<usize, bool> = self
            .video_slots
            .iter()
            .filter(|(_, s)| s.player.has_frame() && s.image.is_some())
            .map(|(&idx, _)| (idx, true))
            .collect();

        let Some(host) = self.windows.get_mut(&window_id) else {
            return;
        };

        let raw_input = host.egui_state.take_egui_input(&host.window);
        let current_tex = host.slide_tex_ids.get(&self.state.current_page).copied();
        let notes_tex = host.notes_tex_ids.get(&self.state.current_page).copied();
        let active_video_textures: HashMap<usize, egui::TextureId> = host
            .video_tex_ids
            .iter()
            .filter(|(idx, _)| ready_video_indices.contains_key(idx))
            .map(|(&idx, &tid)| (idx, tid))
            .collect();

        let role = host.role;
        let full_output = host.egui_ctx.run(raw_input, |ctx| match role {
            WindowRole::Audience => {
                actions = draw_audience_ui(ctx, &self.state, current_tex, &active_video_textures);
            }
            WindowRole::Presenter => {
                actions = draw_presenter_ui(
                    ctx,
                    &self.state,
                    current_tex,
                    notes_tex,
                    &active_video_textures,
                    &host.thumb_tex_ids,
                );
            }
        });

        // Respect egui's requested repaint delay (animations, scroll inertia, hover tooltips)
        // without spinning when the UI is idle.
        let repaint_delay = full_output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|v| v.repaint_delay)
            .unwrap_or(Duration::MAX);
        if repaint_delay.is_zero() {
            host.next_repaint = None;
            host.window.request_redraw();
        } else if repaint_delay < Duration::from_secs(3600) {
            host.next_repaint = Some(Instant::now() + repaint_delay);
        } else {
            host.next_repaint = None;
        }

        host.egui_state
            .handle_platform_output(&host.window, full_output.platform_output);

        let tris = host
            .egui_ctx
            .tessellate(full_output.shapes, full_output.pixels_per_point);

        for (id, delta) in &full_output.textures_delta.set {
            host.egui_renderer
                .update_texture(&device, &queue, *id, delta);
        }

        let screen_desc = ScreenDescriptor {
            size_in_pixels: [host.surface_config.width, host.surface_config.height],
            pixels_per_point: host.window.scale_factor() as f32,
        };

        let output_frame = match host.surface.get_current_texture() {
            Ok(f) => f,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                host.surface.configure(&device, &host.surface_config);
                return;
            }
            Err(e) => {
                log::warn!("Surface acquire error: {e}");
                return;
            }
        };

        let view = output_frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("beamplay-encoder"),
        });

        host.egui_renderer
            .update_buffers(&device, &queue, &mut encoder, &tris, &screen_desc);

        {
            let rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("beamplay-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
            });
            host.egui_renderer
                .render(&mut rpass.forget_lifetime(), &tris, &screen_desc);
        }

        queue.submit(Some(encoder.finish()));
        output_frame.present();

        let desired_slide_phys_w = host
            .egui_ctx
            .data(|d| d.get_temp::<u32>(egui::Id::new("beamplay_desired_slide_phys_w")));
        let mut desired_notes_phys_w: Option<u32> = None;
        let mut desired_thumb_phys_w: Option<u32> = None;
        let mut filmstrip_dragging = false;
        let mut splitter_dragging = false;
        if role == WindowRole::Presenter {
            desired_notes_phys_w = host
                .egui_ctx
                .data(|d| d.get_temp::<u32>(egui::Id::new("beamplay_desired_notes_phys_w")));
            desired_thumb_phys_w = host
                .egui_ctx
                .data(|d| d.get_temp::<u32>(egui::Id::new("beamplay_desired_thumb_phys_w")));
            filmstrip_dragging = host
                .egui_ctx
                .data(|d| d.get_temp::<bool>(egui::Id::new("beamplay_filmstrip_dragging")))
                .unwrap_or(false);
            splitter_dragging = host
                .egui_ctx
                .data(|d| d.get_temp::<bool>(egui::Id::new("beamplay_splitter_dragging")))
                .unwrap_or(false);
        }

        for id in &full_output.textures_delta.free {
            host.egui_renderer.free_texture(id);
        }

        let any_dragging = filmstrip_dragging || splitter_dragging;
        self.sync_slide_ppi(role, desired_slide_phys_w, any_dragging);
        self.sync_notes_ppi(desired_notes_phys_w, any_dragging);
        self.sync_thumbnail_ppi(desired_thumb_phys_w, filmstrip_dragging);

        if !actions.is_empty() {
            self.apply_actions(event_loop, actions);
        }
    }
}

impl ApplicationHandler<AppEvent> for BeamPlayApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.windows.is_empty() {
            if let Err(e) = self.init_windows(event_loop) {
                log::error!("Initialization failed: {e:#}");
                eprintln!("BeamPlay error: {e:#}");
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: AppEvent) {
        match event {
            AppEvent::PdfRendered => {
                let (aud_dirty, pres_dirty) = self.ingest_rendered_pages();
                if aud_dirty {
                    self.request_redraw_audience();
                }
                if pres_dirty {
                    self.request_redraw_presenter();
                }
            }
            AppEvent::VideoFrameReady => {
                if self.update_video_frames(false) {
                    self.request_redraw_all();
                }
            }
            AppEvent::AnnotationsLoaded(annots) => {
                self.state.videos_by_page = annots.videos;
                self.state.links_by_page = annots.links;
                if self.video_slots.is_empty() {
                    self.on_slide_entered();
                }
                self.request_redraw_all();
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        // Handle RedrawRequested directly — passing it to egui_state.on_window_event would return
        // `repaint: true` and re-queue request_redraw() forever at full VSync refresh rate!
        if matches!(event, WindowEvent::RedrawRequested) {
            self.render_window(event_loop, window_id);
            return;
        }

        if let Some(host) = self.windows.get_mut(&window_id) {
            let resp = host.egui_state.on_window_event(&host.window, &event);
            if resp.repaint {
                host.window.request_redraw();
            }
        }

        match event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
            }
            WindowEvent::Resized(new_size) => {
                if let (Some(gpu), Some(host)) = (self.gpu.as_ref(), self.windows.get_mut(&window_id)) {
                    host.resize(&gpu.device, new_size.width, new_size.height);
                    host.window.request_redraw();
                }
                self.schedule_prerender();
            }
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
            }
            WindowEvent::KeyboardInput {
                event: key_event, ..
            } => {
                self.handle_key(event_loop, &key_event);
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        let mut earliest_wake: Option<Instant> = None;

        // 1. Honor finite egui repaint deadlines (hover tooltips, scroll inertia, transitions)
        for host in self.windows.values_mut() {
            if let Some(due) = host.next_repaint {
                if now >= due {
                    host.next_repaint = None;
                    host.window.request_redraw();
                } else {
                    earliest_wake = Some(match earliest_wake {
                        Some(cur) => cur.min(due),
                        None => due,
                    });
                }
            }
        }

        // 2. Expire active toast cleanly once its 2s window elapses
        if let Some((_, at)) = &self.state.toast {
            let expire_at = *at + Duration::from_secs(2);
            if now >= expire_at {
                self.state.toast = None;
                self.request_redraw_presenter();
            } else {
                earliest_wake = Some(match earliest_wake {
                    Some(cur) => cur.min(expire_at),
                    None => expire_at,
                });
            }
        }

        // 3. Presenter periodic tick:
        //    - Active video playback: 250ms for smooth scrub bar telemetry
        //    - Running talk timer: 1000ms (MM:SS resolution)
        //    - Idle (timer paused, no playing video): 30s (HH:MM wall clock only)
        if self.presenter_id.is_some() {
            let interval = if self.state.any_video_playing() {
                Duration::from_millis(250)
            } else if self.state.timer.is_running() {
                Duration::from_secs(1)
            } else {
                Duration::from_secs(30)
            };
            let max_next = now + interval;
            if self.next_timer_tick > max_next {
                self.next_timer_tick = max_next;
            }
            if now >= self.next_timer_tick {
                self.next_timer_tick = now + interval;
                if self.state.any_video_playing() {
                    self.update_video_frames(true);
                }
                self.request_redraw_presenter();
            }
            earliest_wake = Some(match earliest_wake {
                Some(cur) => cur.min(self.next_timer_tick),
                None => self.next_timer_tick,
            });
        }

        match earliest_wake {
            Some(deadline) => event_loop.set_control_flow(ControlFlow::WaitUntil(deadline)),
            None => event_loop.set_control_flow(ControlFlow::Wait),
        }
    }
}

fn open_external_uri(uri: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(uri).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(uri).spawn();
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", uri])
        .spawn();
}

const PDF_SAMPLER_DESC: wgpu::SamplerDescriptor<'static> = wgpu::SamplerDescriptor {
    label: Some("beamplay-pdf-linear"),
    address_mode_u: wgpu::AddressMode::ClampToEdge,
    address_mode_v: wgpu::AddressMode::ClampToEdge,
    address_mode_w: wgpu::AddressMode::ClampToEdge,
    mag_filter: wgpu::FilterMode::Linear,
    min_filter: wgpu::FilterMode::Linear,
    mipmap_filter: wgpu::FilterMode::Nearest,
    lod_min_clamp: 0.0,
    lod_max_clamp: 0.0,
    compare: None,
    anisotropy_clamp: 1,
    border_color: None,
};

/// Yield all page indices `0..total` ordered outward from `center` so visible pages render first.
fn pages_around(center: usize, total: usize) -> Vec<usize> {
    let mut out = Vec::with_capacity(total);
    if total == 0 {
        return out;
    }
    let center = center.min(total - 1);
    out.push(center);
    for dist in 1..total {
        if let Some(p) = center.checked_add(dist) {
            if p < total {
                out.push(p);
            }
        }
        if let Some(p) = center.checked_sub(dist) {
            out.push(p);
        }
    }
    out
}

fn create_rgba_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> GpuImage {
    let size = wgpu::Extent3d {
        width: width.max(1),
        height: height.max(1),
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });

    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * width),
            rows_per_image: Some(height),
        },
        size,
    );

    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    GpuImage {
        texture,
        view,
        width,
        height,
    }
}

/// Insert `page` into `cache`, evicting the least-recently-used entry if full while guaranteeing
/// `protected` (`current_page`) is never evicted when capacity >= 2.
fn insert_lru_protecting_current<V>(
    cache: &mut LruCache<usize, V>,
    page: usize,
    val: V,
    protected: usize,
) -> Option<usize> {
    if cache.contains(&page) {
        cache.put(page, val);
        if page != protected {
            cache.promote(&protected);
        }
        return None;
    }

    let mut evicted = None;
    if cache.len() >= cache.cap().get() {
        cache.promote(&protected);
        evicted = cache.pop_lru().map(|(k, _)| k);
    }
    cache.put(page, val);
    if page != protected {
        cache.promote(&protected);
    }
    evicted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lru_eviction_never_evicts_current_page() {
        let mut cache = LruCache::new(NonZeroUsize::new(4).unwrap());
        // Simulate filling cache with pages 0, 1, 2, 3 (0 is oldest)
        for p in 0..4 {
            assert_eq!(insert_lru_protecting_current(&mut cache, p, p, p), None);
        }
        // User jumps back to oldest page 0 and background prefetch loads pages 4, 5, 6
        let current = 0;
        for next in [4usize, 5, 6] {
            let evicted = insert_lru_protecting_current(&mut cache, next, next, current);
            assert_ne!(
                evicted,
                Some(current),
                "current page {current} must never be evicted when inserting {next}"
            );
            assert!(cache.contains(&current));
        }
    }
}
