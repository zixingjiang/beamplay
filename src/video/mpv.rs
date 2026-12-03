use std::ffi::{c_char, c_int, c_void, CString};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, Result};
use libloading::{Library, Symbol};

// libmpv v2 C API constants (verified against mpv/client.h & mpv/render.h)
const MPV_FORMAT_FLAG: c_int = 3;
const MPV_FORMAT_INT64: c_int = 4;
const MPV_FORMAT_DOUBLE: c_int = 5;

const MPV_RENDER_PARAM_INVALID: c_int = 0;
const MPV_RENDER_PARAM_API_TYPE: c_int = 1;
const MPV_RENDER_PARAM_SW_SIZE: c_int = 17;
const MPV_RENDER_PARAM_SW_FORMAT: c_int = 18;
const MPV_RENDER_PARAM_SW_STRIDE: c_int = 19;
const MPV_RENDER_PARAM_SW_POINTER: c_int = 20;

const MPV_RENDER_UPDATE_FRAME: u64 = 1 << 0;

#[repr(C)]
struct MpvHandle {
    _private: [u8; 0],
}

#[repr(C)]
struct MpvRenderContext {
    _private: [u8; 0],
}

#[repr(C)]
struct MpvEvent {
    event_id: c_int,
    error: c_int,
    reply_userdata: u64,
    data: *mut c_void,
}

#[repr(C)]
struct MpvRenderParam {
    param_type: c_int,
    data: *mut c_void,
}

type MpvRenderUpdateFn = unsafe extern "C" fn(*mut c_void);

type FnMpvCreate = unsafe extern "C" fn() -> *mut MpvHandle;
type FnMpvInitialize = unsafe extern "C" fn(*mut MpvHandle) -> c_int;
type FnMpvTerminateDestroy = unsafe extern "C" fn(*mut MpvHandle);
type FnMpvSetOptionString =
    unsafe extern "C" fn(*mut MpvHandle, *const c_char, *const c_char) -> c_int;
type FnMpvSetPropertyString =
    unsafe extern "C" fn(*mut MpvHandle, *const c_char, *const c_char) -> c_int;
type FnMpvSetProperty =
    unsafe extern "C" fn(*mut MpvHandle, *const c_char, c_int, *mut c_void) -> c_int;
type FnMpvGetProperty =
    unsafe extern "C" fn(*mut MpvHandle, *const c_char, c_int, *mut c_void) -> c_int;
type FnMpvCommand = unsafe extern "C" fn(*mut MpvHandle, *mut *const c_char) -> c_int;
type FnMpvWaitEvent = unsafe extern "C" fn(*mut MpvHandle, f64) -> *mut MpvEvent;
type FnMpvRenderContextCreate =
    unsafe extern "C" fn(*mut *mut MpvRenderContext, *mut MpvHandle, *mut MpvRenderParam) -> c_int;
type FnMpvRenderContextSetUpdateCallback =
    unsafe extern "C" fn(*mut MpvRenderContext, Option<MpvRenderUpdateFn>, *mut c_void);
type FnMpvRenderContextUpdate = unsafe extern "C" fn(*mut MpvRenderContext) -> u64;
type FnMpvRenderContextRender =
    unsafe extern "C" fn(*mut MpvRenderContext, *mut MpvRenderParam) -> c_int;
type FnMpvRenderContextFree = unsafe extern "C" fn(*mut MpvRenderContext);

struct MpvApi {
    _lib: Library,
    create: FnMpvCreate,
    initialize: FnMpvInitialize,
    terminate_destroy: FnMpvTerminateDestroy,
    set_option_string: FnMpvSetOptionString,
    set_property_string: FnMpvSetPropertyString,
    set_property: FnMpvSetProperty,
    get_property: FnMpvGetProperty,
    command: FnMpvCommand,
    wait_event: FnMpvWaitEvent,
    render_context_create: FnMpvRenderContextCreate,
    render_context_set_update_callback: FnMpvRenderContextSetUpdateCallback,
    render_context_update: FnMpvRenderContextUpdate,
    render_context_render: FnMpvRenderContextRender,
    render_context_free: FnMpvRenderContextFree,
}

impl MpvApi {
    fn load() -> Result<Self> {
        let candidates = candidate_libmpv_paths();
        let mut last_err = String::new();
        for path in candidates {
            match unsafe { Library::new(&path) } {
                Ok(lib) => {
                    log::info!("Loaded libmpv from {}", path.display());
                    return unsafe { Self::from_library(lib) };
                }
                Err(e) => {
                    last_err = format!("{}: {e}", path.display());
                }
            }
        }
        Err(anyhow!(
            "Could not load libmpv (install with `brew install mpv` on macOS). Last error: {last_err}"
        ))
    }

    unsafe fn from_library(lib: Library) -> Result<Self> {
        macro_rules! sym {
            ($name:literal, $ty:ty) => {{
                let s: Symbol<$ty> = lib
                    .get($name)
                    .map_err(|e| anyhow!("Missing libmpv symbol {:?}: {e}", $name))?;
                *s
            }};
        }

        Ok(Self {
            create: sym!(b"mpv_create\0", FnMpvCreate),
            initialize: sym!(b"mpv_initialize\0", FnMpvInitialize),
            terminate_destroy: sym!(b"mpv_terminate_destroy\0", FnMpvTerminateDestroy),
            set_option_string: sym!(b"mpv_set_option_string\0", FnMpvSetOptionString),
            set_property_string: sym!(b"mpv_set_property_string\0", FnMpvSetPropertyString),
            set_property: sym!(b"mpv_set_property\0", FnMpvSetProperty),
            get_property: sym!(b"mpv_get_property\0", FnMpvGetProperty),
            command: sym!(b"mpv_command\0", FnMpvCommand),
            wait_event: sym!(b"mpv_wait_event\0", FnMpvWaitEvent),
            render_context_create: sym!(b"mpv_render_context_create\0", FnMpvRenderContextCreate),
            render_context_set_update_callback: sym!(
                b"mpv_render_context_set_update_callback\0",
                FnMpvRenderContextSetUpdateCallback
            ),
            render_context_update: sym!(b"mpv_render_context_update\0", FnMpvRenderContextUpdate),
            render_context_render: sym!(b"mpv_render_context_render\0", FnMpvRenderContextRender),
            render_context_free: sym!(b"mpv_render_context_free\0", FnMpvRenderContextFree),
            _lib: lib,
        })
    }
}

fn candidate_libmpv_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(p) = std::env::var("LIBMPV_PATH") {
        paths.push(PathBuf::from(p));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            #[cfg(target_os = "macos")]
            {
                paths.push(dir.join("libmpv.2.dylib"));
                paths.push(dir.join("libmpv.dylib"));
            }
            #[cfg(target_os = "linux")]
            {
                paths.push(dir.join("libmpv.so.2"));
                paths.push(dir.join("libmpv.so"));
            }
            #[cfg(target_os = "windows")]
            {
                paths.push(dir.join("libmpv-2.dll"));
                paths.push(dir.join("mpv-2.dll"));
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        paths.push(PathBuf::from("/opt/homebrew/lib/libmpv.2.dylib"));
        paths.push(PathBuf::from("/opt/homebrew/lib/libmpv.dylib"));
        paths.push(PathBuf::from("/usr/local/lib/libmpv.2.dylib"));
        paths.push(PathBuf::from("/usr/local/lib/libmpv.dylib"));
        paths.push(PathBuf::from("libmpv.2.dylib"));
        paths.push(PathBuf::from("libmpv.dylib"));
    }

    #[cfg(target_os = "linux")]
    {
        paths.push(PathBuf::from("libmpv.so.2"));
        paths.push(PathBuf::from("libmpv.so"));
        paths.push(PathBuf::from("/usr/lib/x86_64-linux-gnu/libmpv.so.2"));
        paths.push(PathBuf::from("/usr/lib/aarch64-linux-gnu/libmpv.so.2"));
    }

    #[cfg(target_os = "windows")]
    {
        paths.push(PathBuf::from("libmpv-2.dll"));
        paths.push(PathBuf::from("mpv-2.dll"));
    }

    paths
}

struct WakeBox {
    needs_render: Arc<AtomicBool>,
    wake_fn: Box<dyn Fn() + Send + Sync>,
}

unsafe extern "C" fn on_mpv_render_update(ctx: *mut c_void) {
    if ctx.is_null() {
        return;
    }
    let wake = &*(ctx as *const WakeBox);
    wake.needs_render.store(true, Ordering::Release);
    (wake.wake_fn)();
}

pub struct MpvPlayer {
    api: MpvApi,
    handle: *mut MpvHandle,
    render_ctx: *mut MpvRenderContext,
    needs_render: Arc<AtomicBool>,
    wake_box_ptr: *mut WakeBox,
    frame_buf: Vec<u8>,
    frame_width: u32,
    frame_height: u32,
    has_frame: bool,
    loaded_path: Option<PathBuf>,
}

impl MpvPlayer {
    pub fn new(on_frame_ready: impl Fn() + Send + Sync + 'static) -> Result<Self> {
        let api = MpvApi::load()?;

        // libmpv requires C numeric locale (AppKit/winit may alter LC_NUMERIC on macOS).
        unsafe {
            libc::setlocale(libc::LC_NUMERIC, b"C\0".as_ptr() as *const c_char);
        }

        let handle = unsafe { (api.create)() };
        if handle.is_null() {
            return Err(anyhow!("mpv_create() returned null"));
        }

        let set_opt = |k: &str, v: &str| {
            let ck = CString::new(k).unwrap();
            let cv = CString::new(v).unwrap();
            unsafe { (api.set_option_string)(handle, ck.as_ptr(), cv.as_ptr()) }
        };

        set_opt("vo", "libmpv");
        set_opt("hwdec", "auto-copy");
        set_opt("keep-open", "yes");
        set_opt("idle", "yes");
        set_opt("osc", "no");
        set_opt("osd-level", "0");
        set_opt("input-default-bindings", "no");
        set_opt("input-vo-keyboard", "no");
        set_opt("terminal", "no");
        set_opt("audio-display", "no");
        set_opt("video-timing-offset", "0");
        set_opt("sws-fast", "yes");
        set_opt("mute", "yes");
        set_opt("volume", "80");

        let rc = unsafe { (api.initialize)(handle) };
        if rc < 0 {
            unsafe { (api.terminate_destroy)(handle) };
            return Err(anyhow!("mpv_initialize() failed with error code {rc}"));
        }

        let api_type = CString::new("sw").unwrap();
        let mut params = [
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_API_TYPE,
                data: api_type.as_ptr() as *mut c_void,
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];

        let mut render_ctx: *mut MpvRenderContext = ptr::null_mut();
        let rc = unsafe { (api.render_context_create)(&mut render_ctx, handle, params.as_mut_ptr()) };
        if rc < 0 || render_ctx.is_null() {
            unsafe { (api.terminate_destroy)(handle) };
            return Err(anyhow!(
                "mpv_render_context_create(sw) failed with error code {rc}"
            ));
        }

        let needs_render = Arc::new(AtomicBool::new(false));
        let wake_box = Box::new(WakeBox {
            needs_render: Arc::clone(&needs_render),
            wake_fn: Box::new(on_frame_ready),
        });
        let wake_box_ptr = Box::into_raw(wake_box);

        unsafe {
            (api.render_context_set_update_callback)(
                render_ctx,
                Some(on_mpv_render_update),
                wake_box_ptr as *mut c_void,
            );
        }

        Ok(Self {
            api,
            handle,
            render_ctx,
            needs_render,
            wake_box_ptr,
            frame_buf: Vec::new(),
            frame_width: 0,
            frame_height: 0,
            has_frame: false,
            loaded_path: None,
        })
    }

    pub fn load(&mut self, path: &Path, autoplay: bool, loop_video: bool) -> Result<()> {
        if !path.exists() {
            return Err(anyhow!("Video file not found: {}", path.display()));
        }

        self.set_loop(loop_video);
        self.set_muted(true);
        self.set_volume(80.0);
        self.set_speed(1.0);
        self.set_paused(!autoplay);

        let path_str = path.to_string_lossy();
        self.command(&["loadfile", &path_str, "replace"])?;
        self.loaded_path = Some(path.to_path_buf());
        self.has_frame = false;
        self.needs_render.store(true, Ordering::Release);
        Ok(())
    }

    pub fn stop(&mut self) {
        let _ = self.command(&["stop"]);
        self.loaded_path = None;
        self.has_frame = false;
    }

    pub fn has_frame(&self) -> bool {
        self.has_frame
    }

    pub fn set_paused(&mut self, paused: bool) {
        let mut flag: c_int = if paused { 1 } else { 0 };
        let name = CString::new("pause").unwrap();
        unsafe {
            (self.api.set_property)(
                self.handle,
                name.as_ptr(),
                MPV_FORMAT_FLAG,
                &mut flag as *mut c_int as *mut c_void,
            );
        }
    }

    pub fn toggle_pause(&mut self) {
        // If reached EOF with keep-open=yes, restart from 0 when unpausing.
        if self.is_eof_reached() && self.is_paused() {
            self.seek_absolute(0.0);
        }
        let paused = self.is_paused();
        self.set_paused(!paused);
    }

    pub fn set_loop(&mut self, looping: bool) {
        let name = CString::new("loop-file").unwrap();
        let val = CString::new(if looping { "inf" } else { "no" }).unwrap();
        unsafe {
            (self.api.set_property_string)(self.handle, name.as_ptr(), val.as_ptr());
        }
    }

    pub fn set_muted(&mut self, muted: bool) {
        let mut flag: c_int = if muted { 1 } else { 0 };
        let name = CString::new("mute").unwrap();
        unsafe {
            (self.api.set_property)(
                self.handle,
                name.as_ptr(),
                MPV_FORMAT_FLAG,
                &mut flag as *mut c_int as *mut c_void,
            );
        }
    }

    pub fn set_volume(&mut self, volume: f64) {
        let mut val = volume.clamp(0.0, 100.0);
        let name = CString::new("volume").unwrap();
        unsafe {
            (self.api.set_property)(
                self.handle,
                name.as_ptr(),
                MPV_FORMAT_DOUBLE,
                &mut val as *mut f64 as *mut c_void,
            );
        }
    }

    pub fn set_speed(&mut self, speed: f64) {
        let mut val = speed.clamp(0.25, 4.0);
        let name = CString::new("speed").unwrap();
        unsafe {
            (self.api.set_property)(
                self.handle,
                name.as_ptr(),
                MPV_FORMAT_DOUBLE,
                &mut val as *mut f64 as *mut c_void,
            );
        }
    }

    pub fn seek_absolute(&mut self, seconds: f64) {
        let s = format!("{:.3}", seconds.max(0.0));
        let _ = self.command(&["seek", &s, "absolute", "exact"]);
    }

    pub fn seek_relative(&mut self, delta: f64) {
        let s = format!("{:.3}", delta);
        let _ = self.command(&["seek", &s, "relative", "exact"]);
    }

    pub fn is_paused(&self) -> bool {
        self.get_flag("pause").unwrap_or(true)
    }

    pub fn is_muted(&self) -> bool {
        self.get_flag("mute").unwrap_or(true)
    }

    pub fn volume(&self) -> f64 {
        self.get_double("volume").unwrap_or(80.0).clamp(0.0, 100.0)
    }

    pub fn speed(&self) -> f64 {
        self.get_double("speed").unwrap_or(1.0).clamp(0.25, 4.0)
    }

    pub fn is_eof_reached(&self) -> bool {
        self.get_flag("eof-reached").unwrap_or(false)
    }

    pub fn position(&self) -> f64 {
        self.get_double("time-pos").unwrap_or(0.0).max(0.0)
    }

    pub fn duration(&self) -> f64 {
        self.get_double("duration").unwrap_or(0.0).max(0.0)
    }

    pub fn video_dimensions(&self) -> Option<(u32, u32)> {
        let w = self.get_i64("dwidth").or_else(|| self.get_i64("width"))?;
        let h = self.get_i64("dheight").or_else(|| self.get_i64("height"))?;
        if w > 0 && h > 0 {
            Some((w as u32, h as u32))
        } else {
            None
        }
    }

    /// Drain pending mpv events without blocking.
    pub fn poll_events(&mut self) {
        loop {
            let ev = unsafe { (self.api.wait_event)(self.handle, 0.0) };
            if ev.is_null() {
                break;
            }
            let id = unsafe { (*ev).event_id };
            if id == 0 {
                break;
            }
        }
    }

    /// If a new video frame is available, render it into the internal RGBA buffer
    /// and return `(width, height, &[u8])`.
    pub fn render_if_updated(&mut self, max_width: u32, max_height: u32) -> Option<(u32, u32, &[u8])> {
        self.poll_events();

        if !self.needs_render.swap(false, Ordering::AcqRel) {
            return None;
        }

        let flags = unsafe { (self.api.render_context_update)(self.render_ctx) };
        if (flags & MPV_RENDER_UPDATE_FRAME) == 0 {
            return None;
        }

        let (src_w, src_h) = self.video_dimensions().unwrap_or((1280, 720));
        let (target_w, target_h) = fit_dimensions(src_w, src_h, max_width.max(64), max_height.max(64));

        let stride = (target_w as usize) * 4;
        let needed = stride * (target_h as usize);
        if self.frame_buf.len() != needed {
            self.frame_buf.resize(needed, 0);
        }

        let mut size = [target_w as c_int, target_h as c_int];
        let fmt = CString::new("rgb0").unwrap();
        let mut stride_val = stride;

        let mut params = [
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_SW_SIZE,
                data: size.as_mut_ptr() as *mut c_void,
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_SW_FORMAT,
                data: fmt.as_ptr() as *mut c_void,
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_SW_STRIDE,
                data: &mut stride_val as *mut usize as *mut c_void,
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_SW_POINTER,
                data: self.frame_buf.as_mut_ptr() as *mut c_void,
            },
            MpvRenderParam {
                param_type: MPV_RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];

        let rc = unsafe { (self.api.render_context_render)(self.render_ctx, params.as_mut_ptr()) };
        if rc < 0 {
            log::warn!("mpv_render_context_render failed: {rc}");
            return None;
        }

        // rgb0 leaves alpha byte undefined; force opaque 255 for wgpu Rgba8UnormSrgb upload.
        for px in self.frame_buf.chunks_exact_mut(4) {
            px[3] = 255;
        }

        self.frame_width = target_w;
        self.frame_height = target_h;
        self.has_frame = true;
        Some((target_w, target_h, &self.frame_buf))
    }

    fn command(&self, args: &[&str]) -> Result<()> {
        let cstrings: Vec<CString> = args
            .iter()
            .map(|s| CString::new(*s))
            .collect::<std::result::Result<_, _>>()?;
        let mut ptrs: Vec<*const c_char> = cstrings.iter().map(|s| s.as_ptr()).collect();
        ptrs.push(ptr::null());
        let rc = unsafe { (self.api.command)(self.handle, ptrs.as_mut_ptr()) };
        if rc < 0 {
            Err(anyhow!("mpv_command({args:?}) failed with code {rc}"))
        } else {
            Ok(())
        }
    }

    fn get_flag(&self, name: &str) -> Option<bool> {
        let cname = CString::new(name).ok()?;
        let mut val: c_int = 0;
        let rc = unsafe {
            (self.api.get_property)(
                self.handle,
                cname.as_ptr(),
                MPV_FORMAT_FLAG,
                &mut val as *mut c_int as *mut c_void,
            )
        };
        if rc >= 0 { Some(val != 0) } else { None }
    }

    fn get_double(&self, name: &str) -> Option<f64> {
        let cname = CString::new(name).ok()?;
        let mut val: f64 = 0.0;
        let rc = unsafe {
            (self.api.get_property)(
                self.handle,
                cname.as_ptr(),
                MPV_FORMAT_DOUBLE,
                &mut val as *mut f64 as *mut c_void,
            )
        };
        if rc >= 0 { Some(val) } else { None }
    }

    fn get_i64(&self, name: &str) -> Option<i64> {
        let cname = CString::new(name).ok()?;
        let mut val: i64 = 0;
        let rc = unsafe {
            (self.api.get_property)(
                self.handle,
                cname.as_ptr(),
                MPV_FORMAT_INT64,
                &mut val as *mut i64 as *mut c_void,
            )
        };
        if rc >= 0 { Some(val) } else { None }
    }
}

impl Drop for MpvPlayer {
    fn drop(&mut self) {
        unsafe {
            (self.api.render_context_set_update_callback)(self.render_ctx, None, ptr::null_mut());
            (self.api.render_context_free)(self.render_ctx);
            (self.api.terminate_destroy)(self.handle);
            if !self.wake_box_ptr.is_null() {
                drop(Box::from_raw(self.wake_box_ptr));
            }
        }
    }
}

fn fit_dimensions(src_w: u32, src_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    if src_w <= max_w && src_h <= max_h {
        return (src_w.max(2), src_h.max(2));
    }
    let scale_w = max_w as f64 / src_w as f64;
    let scale_h = max_h as f64 / src_h as f64;
    let scale = scale_w.min(scale_h);
    let w = ((src_w as f64 * scale).round() as u32).clamp(2, max_w);
    let h = ((src_h as f64 * scale).round() as u32).clamp(2, max_h);
    (w, h)
}
