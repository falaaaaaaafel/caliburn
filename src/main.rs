//! Caliburn: Chromium pages in a Slint window.

mod adblock;
mod app;
mod cef_engine;
mod config;
mod downloads;
mod extensions;
mod hid;
mod importer;
mod lookalike;
mod media;
mod palette;
mod profiles;
mod services;
mod sites;
mod spaces;
mod storage;
mod system;
mod vault;
mod webapps;
mod well_known;

/// The compiled `ui/app.slint`.
mod ui {
    #![allow(clippy::all)]
    slint::include_modules!();
}

use std::path::Path;

use anyhow::{Context, Result};
use clap::Parser;

use cef_engine::{Launch, Started};
use profiles::Profiles;

#[derive(Parser, Debug)]
#[command(name = "caliburn", version, about = "A web browser for Linux that puts safety first, built on Chromium")]
struct Cli {
    /// Address or search terms to open.
    url: Vec<String>,
    /// Open this profile (its name or id) instead of the last used one.
    #[arg(long)]
    profile: Option<String>,
    /// Open this address in a window of its own, as an installed app.
    #[arg(long, value_name = "URL", conflicts_with = "url")]
    app: Option<String>,
    /// The space whose logins that app uses, by its number.
    #[arg(long, requires = "app")]
    space: Option<spaces::SpaceId>,
    /// Draw pages without the graphics card for this session.
    #[arg(long)]
    disable_gpu: bool,
}

fn main() -> std::process::ExitCode {
    // Chromium starts this program again for its own processes.
    if let Some(code) = cef_engine::run_subprocess() {
        return std::process::ExitCode::from(code.clamp(0, 255) as u8);
    }
    let cli = Cli::parse();
    match run(&cli) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("caliburn: {err:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// Open the window system. Without a usable GPU (asked for, or OpenGL fails) the
/// chrome is drawn in software too, unless the user chose a backend themselves.
fn select_backend(disable_gpu: bool) -> Result<()> {
    let select = |renderer: &str| slint::BackendSelector::new().backend_name("winit".into()).renderer_name(renderer.into()).select();
    let user_choice = std::env::var_os("SLINT_BACKEND").is_some();
    if disable_gpu && !user_choice {
        return select("software").context("cannot open a window (is a Wayland or X11 session running?)");
    }
    match select("femtovg") {
        Ok(()) => Ok(()),
        Err(_) if !user_choice => select("software").context("cannot open a window (is a Wayland or X11 session running?)"),
        Err(err) => Err(err).context("cannot open a window (is a Wayland or X11 session running?)"),
    }
}

/// The kernel or a security module forbids what Chromium's sandbox needs. Say so, in a window too
/// (Caliburn is mostly started from a menu, where nobody reads stderr), and do not start: every
/// page would run with all the rights of the user's account.
fn refuse_without_sandbox(disable_gpu: bool) -> Result<()> {
    use slint::ComponentHandle as _;
    const REASON: &str = "Chromium's sandbox cannot run on this system, because it does not allow unprivileged user namespaces. Caliburn does not open pages without the sandbox.";
    if select_backend(disable_gpu).is_ok()
        && let Ok(window) = ui::SandboxRefused::new()
    {
        window.set_reason(REASON.into());
        window.set_fix(sandbox_fix().into());
        window.on_quit(|| drop(slint::quit_event_loop()));
        let _ = window.run();
    }
    anyhow::bail!("{REASON}\nTo allow it: {}", sandbox_fix())
}

/// The setting that is in the way, as a command.
fn sandbox_fix() -> &'static str {
    let is = |path: &str, value: &str| std::fs::read_to_string(path).is_ok_and(|v| v.trim() == value);
    if is("/proc/sys/kernel/unprivileged_userns_clone", "0") {
        "sudo sysctl -w kernel.unprivileged_userns_clone=1"
    } else if is("/proc/sys/user/max_user_namespaces", "0") {
        "sudo sysctl -w user.max_user_namespaces=15000"
    } else if is("/proc/sys/kernel/apparmor_restrict_unprivileged_userns", "1") {
        "install Caliburn from its .deb package, which brings the AppArmor profile it needs"
    } else {
        "ask whoever manages this computer to allow unprivileged user namespaces"
    }
}

/// Whether Chromium can keep the key of its cookies in the keyring; `None` if the user does not want to
/// start. Chromium deletes the cookies it has no key for, so the keyring is opened before it starts.
fn open_keyring(services: &services::Services) -> Result<Option<bool>> {
    use vault::keyring::{self, Error};
    const SEALED: &str = "cookies_sealed";
    let there = keyring::exists();
    // The running Caliburn has asked already.
    if services.profiles.in_use(&services.profile_id) {
        return Ok(Some(there));
    }
    let sealed = services::db().setting(SEALED)?.is_some();
    loop {
        let opened = if keyring::exists() { keyring::open() } else { Err(Error::NoBus("none is installed".into())) };
        match opened {
            Ok(()) => {
                if !sealed {
                    services::db().set_setting(SEALED, "1")?;
                }
                return Ok(Some(true));
            }
            Err(Error::Locked(_) | Error::Timeout) => {}
            Err(_) if sealed => {}
            // This computer has never had one that works.
            Err(_) => return Ok(Some(false)),
        }
        match ask_about_keyring(sealed)? {
            Answer::Again => {}
            Answer::Without => {
                services::db().remove_setting(SEALED)?;
                return Ok(Some(false));
            }
            Answer::Leave => return Ok(None),
        }
    }
}

#[derive(Clone, Copy)]
enum Answer {
    Again,
    Without,
    Leave,
}

/// `sealed`: there are cookies that only the keyring can open.
fn ask_about_keyring(sealed: bool) -> Result<Answer> {
    use slint::ComponentHandle as _;
    let window = ui::KeyringClosed::new()?;
    window.set_sealed(sealed);
    let answer = std::rc::Rc::new(std::cell::Cell::new(Answer::Leave));
    let reply = |with: Answer| {
        let answer = answer.clone();
        move || {
            answer.set(with);
            let _ = slint::quit_event_loop();
        }
    };
    window.on_again(reply(Answer::Again));
    window.on_without(reply(Answer::Without));
    window.on_leave(reply(Answer::Leave));
    window.run()?;
    Ok(answer.get())
}

/// Install the desktop entry and icon if missing, off the start-up path.
fn services_integration() {
    std::thread::spawn(system::desktop::ensure_desktop_integration);
}

fn run(cli: &Cli) -> Result<()> {
    let app_url = cli.app.as_deref().map(webapps::app_url).transpose()?;
    // Chromium's DevTools pipe needs fds 3 and 4: before a window or file can take them.
    cef_engine::reserve_pipe()?;
    // Before any thread exists: it forks.
    let sandbox = cef_engine::sandbox_available();
    // Also before any thread: it changes the environment.
    cef_engine::branding::claim_desktop_entry();
    if !sandbox {
        return refuse_without_sandbox(cli.disable_gpu);
    }
    let profiles = Profiles::open(profiles::data_root());
    let profile = match &cli.profile {
        Some(wanted) => profiles
            .list()
            .into_iter()
            .find(|p| p.id == *wanted || p.name.eq_ignore_ascii_case(wanted))
            .with_context(|| format!("there is no profile named {wanted:?}"))?,
        None => profiles.last_used(),
    };
    let mut urls = app::address::from_command_line(cli.url.clone());

    select_backend(cli.disable_gpu)?;
    services_integration();

    let services = services::init(profiles, &profile)?;
    let _ = services.profiles.set_last_used(&profile.id);
    let config = services.config();
    let Some(keyring) = open_keyring(services)? else { return Ok(()) };
    let launch = Launch {
        hardware: config.engine.hardware_acceleration && !cli.disable_gpu,
        extensions: !services::db().chrome_extensions()?.is_empty(),
        keyring,
        user_agent: config.engine.custom_user_agent.clone(),
        widevine: config.engine.widevine_path.clone(),
    };
    let chromium = services.dir.join("chromium");
    let started = cef_engine::start(&launch, &chromium)?;
    match started {
        Started::HandedOver => return Ok(()),
        Started::Running => {}
    }
    services.sites.apply(&config);
    // The first start offers to bring data over from another browser.
    let first_run = app_url.is_none() && services::db().setting("welcomed")?.is_none();
    if first_run {
        services::db().set_setting("welcomed", "1")?;
    }
    if first_run && urls.is_empty() {
        urls.push("caliburn://welcome/".into());
    }
    system::clipboard::start();
    let start = match app_url {
        Some(url) if cli.space.is_none_or(|space| services.spaces.exists(space)) => app::Start::App(url, cli.space),
        Some(_) => {
            // Said in the browser: whoever clicked the icon of an app sees no terminal.
            slint::Timer::single_shot(std::time::Duration::from_secs(1), || app::notify_error(app::NO_SPACE.into()));
            app::Start::Browser(urls)
        }
        None => app::Start::Browser(urls),
    };
    let result = run_window(services, start);
    services.gate.lock();
    system::clipboard::clear_secret(None);
    let spaces = services.spaces.all();
    let forget = services.config().privacy.clear_on_exit;
    if forget {
        cef_engine::contexts::sign_out(spaces.iter().map(|s| s.id).collect());
        let _ = services::db().clear_history(None, 0);
        let _ = app::forget_icons();
    }
    services.save_counters();
    cef_engine::view::close_all();
    cef_engine::contexts::release();
    cef::shutdown();
    if forget {
        spaces.iter().for_each(|space| clear_site_data(&chromium.join(spaces::folder(space.id))));
    }
    spaces::sweep(&chromium, &spaces);
    cef_engine::contexts::tidy(&chromium, &spaces, &services.extensions.ids());
    result
}

fn run_window(services: &'static services::Services, start: app::Start) -> Result<()> {
    app::create(services, start)?;
    services.start_maintenance();
    services.runtime.spawn(async {
        if let Err(err) = services::get().media.serve().await {
            eprintln!("caliburn: media keys and the desktop's player controls are not available: {err}");
        }
    });
    services.runtime.spawn(async {
        if let Err(err) = system::desktop::watch_absence(app::passwords::lock).await {
            eprintln!("caliburn: saved passwords are not locked when the computer sleeps: {err}");
        }
    });
    services.runtime.spawn(async {
        if let Err(err) = system::notifications::watch().await {
            eprintln!("caliburn: clicking a notification does not bring its page to the front: {err}");
        }
    });
    services.runtime.spawn(async {
        if let Err(err) = end_with_session().await {
            eprintln!("caliburn: a session that ends takes the last changes with it: {err}");
        }
    });
    slint::run_event_loop_until_quit()?;
    Ok(())
}

/// When the user logs out, or stops it in a terminal: close as if the user had closed every window, so
/// that everything is saved. Chromium must have started.
async fn end_with_session() -> std::io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    // Chromium's own handlers end the program before the last cookies are on the disk, also with
    // `disable_signal_handlers`, and what is there is called along with ours.
    for number in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        // SAFETY: the default needs nothing of ours.
        unsafe { libc::signal(number, libc::SIG_DFL) };
    }
    let (mut end, mut stop, mut gone) = (signal(SignalKind::terminate())?, signal(SignalKind::interrupt())?, signal(SignalKind::hangup())?);
    tokio::select! {
        _ = end.recv() => {}
        _ = stop.recv() => {}
        _ = gone.recv() => {}
    }
    app::quit_all();
    Ok(())
}

/// What sites stored, except the storage of extensions. Chromium must not be running.
fn clear_site_data(profile: &Path) {
    for file in ["Cookies", "Cookies-journal"] {
        let _ = std::fs::remove_file(profile.join(file));
    }
    for folder in ["Local Storage", "Session Storage", "Cache", "Code Cache", "File System", "shared_proto_db"] {
        let _ = std::fs::remove_dir_all(profile.join(folder));
    }
    for folder in ["IndexedDB", "Service Worker"] {
        for entry in std::fs::read_dir(profile.join(folder)).into_iter().flatten().flatten() {
            if !entry.file_name().to_string_lossy().starts_with("chrome-extension_") && folder == "IndexedDB" {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_windows_are_asked_for_on_the_command_line() {
        let cli = Cli::try_parse_from(["caliburn", "--app=https://hub.atk.pro/", "--profile=work"]).unwrap();
        assert_eq!((cli.app.as_deref(), cli.profile.as_deref()), (Some("https://hub.atk.pro/"), Some("work")));
        assert!(cli.url.is_empty());
        let apart = Cli::try_parse_from(["caliburn", "--app", "https://hub.atk.pro/"]).unwrap();
        assert_eq!(apart.app, cli.app);
        assert!(Cli::try_parse_from(["caliburn", "--app"]).is_err());
        assert!(Cli::try_parse_from(["caliburn", "--app=https://a.test/", "extra"]).is_err());
        assert!(webapps::app_url(cli.app.as_deref().unwrap()).is_ok());
    }
}
