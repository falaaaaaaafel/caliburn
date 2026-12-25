//! The Chromium engine: process bootstrap, command line and global start-up.
//!
//! CEF runs its browser-process UI thread itself (`multi_threaded_message_loop`),
//! so a vsync wait in Slint never delays a Chromium frame and the other way
//! round. Everything CEF reports reaches the UI through [`emit`]; everything
//! the UI asks of CEF goes through [`on_ui`].
//!
//! One Caliburn process serves one profile: its `root_cache_path` is the
//! profile's own folder, so cookies, cache, extensions and crashes of two
//! profiles never meet, and both can be open at the same time. Inside it the
//! spaces are kept apart by [`contexts`].

pub mod branding;
pub mod cdp;
pub mod certs;
pub mod client;
pub mod contexts;
pub mod cookies;
pub mod drag;
pub mod history;
pub mod icon;
pub mod input;
pub mod insecure;
pub mod nss;
pub mod pages;
pub mod pipe;
pub mod surface;
pub mod view;
pub mod widevine;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use anyhow::{Result, bail};
use cef::*;

pub use client::EngineEvent;
pub use view::{View, ViewId};

/// Frames per second CEF may deliver to a view.
pub const FRAME_RATE: i32 = 144;

static READY: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());
/// Shared textures were tried and did not work in this session.
static HARDWARE_FAILED: AtomicBool = AtomicBool::new(false);

pub fn text(value: CefStringUserfree) -> String {
    CefString::from(&value).to_string()
}

pub fn opt_text(value: Option<&CefString>) -> String {
    value.map(|v| v.to_string()).unwrap_or_default()
}

pub fn is_subprocess() -> bool {
    std::env::args().any(|a| a.starts_with("--type="))
}

/// Options that decide Chromium's command line.
#[derive(Debug, Clone, Default)]
pub struct Launch {
    pub hardware: bool,
    /// There is an extension to run. Without one, the DevTools connection that loads them does not exist.
    pub extensions: bool,
    /// Keep the key of Chromium's cookies in the desktop's keyring.
    pub keyring: bool,
    pub user_agent: Option<String>,
    /// The user's `WidevineCdm` folder; empty to search for one.
    pub widevine: String,
}

#[derive(Debug)]
struct Switches {
    list: Vec<(&'static str, Option<&'static str>)>,
    render_node: Option<String>,
    /// Its folder.
    chromium: PathBuf,
}

// On Intel-primary hybrid laptops Chromium can probe only the NVIDIA node,
// reject it for VA-API and leave the Intel compositor with software video.
fn intel_render_node(drm: &Path) -> Option<String> {
    let mut intel = None;
    let mut nvidia = false;
    for entry in std::fs::read_dir(drm).ok()?.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|n| n.starts_with("renderD")) else { continue };
        let device = entry.path().join("device");
        let read = |file: &str| std::fs::read_to_string(device.join(file)).unwrap_or_default();
        match read("vendor").trim() {
            "0x8086" if read("boot_vga").trim() == "1" => intel = Some(format!("/dev/dri/{name}")),
            "0x10de" => nvidia = true,
            _ => {}
        }
    }
    intel.filter(|_| nvidia)
}

fn switches(launch: &Launch, chromium: &Path) -> Switches {
    let mut list = vec![
        // The pipe makes Chromium claim it is driven by automation. It is not: a person is browsing.
        // CEF 158's FedCM account chooser dereferences a missing Chrome window
        // in windowless Alloy tabs. Keep sites on their normal sign-in fallback.
        ("disable-blink-features", Some("AutomationControlled,FedCm")),
        ("no-default-browser-check", None),
        ("no-first-run", None),
        // Caliburn has its own MPRIS player and its own pop-up and translate UI.
        // The process that talks to every server is the next thing to attack after the page's own.
        // Chromium for Linux leaves it without a sandbox unless told otherwise.
        ("enable-features", Some("NetworkServiceSandbox")),
        ("disable-features", Some("HardwareMediaKeyHandling,Translate,GlobalMediaControls")),
        // "basic" encrypts cookies with a key that is in Chromium's source code: no protection at all.
        ("password-store", Some(if launch.keyring { "gnome-libsecret" } else { "basic" })),
    ];
    if launch.extensions {
        // Caliburn's own in-process DevTools pipe: the only way to load extensions at run time.
        list.push(("remote-debugging-pipe", None));
        list.push(("enable-unsafe-extension-debugging", None));
    }
    let x11 = launch.hardware && std::env::var_os("DISPLAY").is_some();
    if x11 {
        // The only combination in which Chromium can export its frames as dmabufs on Linux.
        list.push(("ozone-platform", Some("x11")));
        list.push(("use-angle", Some("gl-egl")));
    } else if std::env::var_os("DISPLAY").is_none() {
        list.push(("ozone-platform", Some("headless")));
    }
    if !launch.hardware {
        list.push(("disable-gpu", None));
    }
    // For the tests: pages get a moving picture and a beep in place of the real camera and microphone.
    // It gives a page nothing; the user is asked, and the sign is shown, as always.
    if std::env::var_os("CALIBURN_TEST_CAMERA").is_some() {
        list.push(("use-fake-device-for-media-stream", None));
    }
    let render_node = if x11
        && std::env::var_os("DRI_PRIME").is_none() && std::env::var_os("__NV_PRIME_RENDER_OFFLOAD").is_none()
        && matches!(std::env::var("LIBVA_DRIVER_NAME").as_deref(), Err(std::env::VarError::NotPresent) | Ok("nvidia" | "iHD"))
    {
        intel_render_node(Path::new("/sys/class/drm")).filter(|node| std::fs::OpenOptions::new().read(true).write(true).open(node).is_ok())
    } else {
        None
    };
    Switches { list, render_node, chromium: chromium.into() }
}

wrap_app! {
    struct CaliburnApp {
        switches: Option<Arc<Switches>>,
    }

    impl App {
        fn on_before_command_line_processing(&self, process_type: Option<&CefString>, command_line: Option<&mut CommandLine>) {
            let browser = process_type.is_none_or(|t| t.to_string().is_empty());
            let (Some(switches), Some(line), true) = (&self.switches, command_line, browser) else { return };
            if let Some(node) = &switches.render_node {
                line.append_switch_with_value(Some(&"render-node-override".into()), Some(&node.as_str().into()));
            }
            for (name, value) in &switches.list {
                match value {
                    Some(v) => line.append_switch_with_value(Some(&(*name).into()), Some(&(*v).into())),
                    None => line.append_switch(Some(&(*name).into())),
                }
            }
        }

        // Runs in every process, so renderers treat caliburn:// as a secure, isolated origin.
        fn on_register_custom_schemes(&self, registrar: Option<&mut SchemeRegistrar>) {
            let Some(registrar) = registrar else { return };
            let options = |list: &[SchemeOptions]| list.iter().fold(0, |acc, o| acc | *o.as_ref() as i32);
            let shared = options(&[
                SchemeOptions::STANDARD,
                SchemeOptions::SECURE,
                SchemeOptions::CORS_ENABLED,
                SchemeOptions::FETCH_ENABLED,
            ]);
            let isolated = shared | options(&[SchemeOptions::DISPLAY_ISOLATED]);
            registrar.add_custom_scheme(Some(&pages::SCHEME.into()), isolated);
            // Extensions fetch from this one, which isolation would forbid; it checks who asks.
            registrar.add_custom_scheme(Some(&pages::BRIDGE_SCHEME.into()), shared);
        }

        fn resource_bundle_handler(&self) -> Option<ResourceBundleHandler> {
            self.switches.as_ref().map(|_| branding::resources())
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            self.switches.as_ref().map(|s| CaliburnProcess::new(s.render_node.is_some(), s.chromium.clone()))
        }
    }
}

wrap_browser_process_handler! {
    struct CaliburnProcess { intel_video: bool, chromium: PathBuf, }

    impl BrowserProcessHandler {
        // Linux can fork the GPU process from a zygote. Let libva choose the
        // driver for the Intel node in either case, without changing Caliburn's environment.
        fn on_before_child_process_launch(&self, command_line: Option<&mut CommandLine>) {
            if self.intel_video && let Some(line) = command_line
                && matches!(text(line.switch_value(Some(&"type".into()))).as_str(), "zygote" | "gpu-process")
            {
                line.append_switch(Some(&"caliburn-intel-video".into()));
            }
        }

        fn on_context_initialized(&self) {
            contexts::start(&self.chromium);
            *READY.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
            READY.1.notify_all();
        }

        // Another `caliburn` was started for this profile: open its address here.
        fn on_already_running_app_relaunch(&self, command_line: Option<&mut CommandLine>, _directory: Option<&CefString>) -> i32 {
            let mut args = CefStringList::default();
            let (mut app, mut space) = (String::new(), String::new());
            if let Some(line) = command_line {
                line.arguments(Some(&mut args));
                app = text(line.switch_value(Some(&"app".into())));
                space = text(line.switch_value(Some(&"space".into())));
            }
            let args = args.into_iter().map(|a| a.to_string()).collect();
            emit(EngineEvent::Relaunched { args, app: Some(app).filter(|a| !a.is_empty()), space: space.parse().ok() });
            1
        }
    }
}

/// Run a Chromium child process to completion if this is one.
/// Must be the first thing `main` does: no threads, no files, no CLI parsing.
pub fn run_subprocess() -> Option<i32> {
    if std::env::args().any(|arg| arg == "--caliburn-intel-video") && std::env::var("LIBVA_DRIVER_NAME").as_deref() == Ok("nvidia") {
        // SAFETY: single-threaded child entry, before any CEF calls or worker threads.
        unsafe { std::env::remove_var("LIBVA_DRIVER_NAME") };
    }
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    if !is_subprocess() {
        return None;
    }
    let args = args::Args::new();
    Some(execute_process(Some(args.as_main_args()), Some(&mut CaliburnApp::new(None)), std::ptr::null_mut()))
}

/// Whether Chromium's namespace sandbox can work here. Some systems forbid
/// unprivileged user namespaces. Caliburn does not start there (see `main`):
/// it has no way to open pages without the sandbox, on purpose.
pub fn sandbox_available() -> bool {
    // SAFETY: the child only calls async-signal-safe functions and exits.
    unsafe {
        match libc::fork() {
            0 => libc::_exit(i32::from(libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWPID) != 0)),
            -1 => false,
            pid => {
                let mut status = 0;
                libc::waitpid(pid, &mut status, 0) == pid && libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0
            }
        }
    }
}

pub enum Started {
    Running,
    /// Another Caliburn owns this profile and took over the request.
    HandedOver,
}

/// Claim fds 3 and 4 for Chromium's DevTools pipe. Call first thing in `main`.
pub fn reserve_pipe() -> Result<()> {
    pipe::open()
}

/// Start Chromium for the profile stored in `cache_root`.
pub fn start(launch: &Launch, cache_root: &Path) -> Result<Started> {
    std::fs::create_dir_all(cache_root)?;
    if launch.extensions { pipe::open()? } else { pipe::close() }
    widevine::register(&launch.widevine, cache_root);
    let args = args::Args::new();
    let root = cache_root.to_string_lossy();
    let settings = Settings {
        // Never anything else: without the sandbox a hole in Chromium is a hole in the whole account.
        no_sandbox: 0,
        multi_threaded_message_loop: 1,
        windowless_rendering_enabled: 1,
        persist_session_cookies: 1,
        root_cache_path: root.as_ref().into(),
        cache_path: cache_root.join("Default").to_string_lossy().as_ref().into(),
        log_file: cache_root.join("chromium.log").to_string_lossy().as_ref().into(),
        log_severity: LogSeverity::ERROR,
        user_agent: launch.user_agent.as_deref().unwrap_or_default().into(),
        background_color: 0xffff_ffff,
        ..Default::default()
    };
    let mut app = CaliburnApp::new(Some(Arc::new(switches(launch, cache_root))));
    if initialize(Some(args.as_main_args()), Some(&settings), Some(&mut app), std::ptr::null_mut()) != 1 {
        // CEF forwards our arguments to a running instance and reports "normal exit".
        if get_exit_code() == sys::cef_resultcode_t::CEF_RESULT_CODE_NORMAL_EXIT_PROCESS_NOTIFIED as i32 {
            return Ok(Started::HandedOver);
        }
        bail!("Chromium did not start (exit code {}); see {}", get_exit_code(), cache_root.join("chromium.log").display());
    }
    let ready = READY.0.lock().unwrap_or_else(|e| e.into_inner());
    let (ready, _) = READY.1.wait_timeout_while(ready, Duration::from_secs(30), |r| !*r).unwrap_or_else(|e| e.into_inner());
    if !*ready {
        bail!("Chromium started but did not become ready within 30 seconds");
    }
    drop(ready);
    if !launch.hardware {
        HARDWARE_FAILED.store(true, Ordering::Relaxed);
    }
    pipe::start();
    Ok(Started::Running)
}

pub fn hardware_usable(window: u32) -> bool {
    !HARDWARE_FAILED.load(Ordering::Relaxed) && std::env::var_os("DISPLAY").is_some() && surface::gl(window).is_some()
}

/// Give up on shared textures for this session. Returns false if already known.
pub fn hardware_failed() -> bool {
    !HARDWARE_FAILED.swap(true, Ordering::Relaxed)
}

/// Send an event to the Slint thread, in order.
pub fn emit(event: EngineEvent) {
    let _ = slint::invoke_from_event_loop(move || crate::app::on_engine_event(event));
}

type Job = Box<dyn FnOnce() + Send>;

wrap_task! {
    struct UiTask {
        job: Arc<Mutex<Option<Job>>>,
    }

    impl Task {
        fn execute(&self) {
            let job = self.job.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(job) = job {
                job();
            }
        }
    }
}

/// Run `f` on CEF's UI thread, in order.
pub fn on_ui(f: impl FnOnce() + Send + 'static) {
    post_task(ThreadId::UI, Some(&mut UiTask::new(Arc::new(Mutex::new(Some(Box::new(f)))))));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_intel_primary_hybrids_get_an_intel_node() {
        let drm = tempfile::tempdir().unwrap();
        let intel = drm.path().join("renderD131/device");
        let nvidia = drm.path().join("renderD128/device");
        std::fs::create_dir_all(&intel).unwrap();
        std::fs::write(intel.join("vendor"), "0x8086\n").unwrap();
        std::fs::write(intel.join("boot_vga"), "1\n").unwrap();
        assert_eq!(intel_render_node(drm.path()), None);
        std::fs::create_dir_all(&nvidia).unwrap();
        std::fs::write(nvidia.join("vendor"), "0x10de\n").unwrap();
        assert_eq!(intel_render_node(drm.path()).as_deref(), Some("/dev/dri/renderD131"));
        std::fs::write(intel.join("boot_vga"), "0\n").unwrap();
        assert_eq!(intel_render_node(drm.path()), None);
    }

    #[test]
    fn software_launch_disables_gpu_and_leaves_device_selection_alone() {
        let args = switches(&Launch::default(), Path::new("/tmp"));
        assert!(args.list.contains(&("disable-gpu", None)));
        assert!(args.render_node.is_none());
        assert!(!switches(&Launch { hardware: true, ..Launch::default() }, Path::new("/tmp")).list.contains(&("disable-gpu", None)));
    }
}
