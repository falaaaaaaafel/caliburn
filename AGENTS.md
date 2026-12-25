# AGENTS.md

Guidance for working with the code in this repository.

Caliburn is a Linux web browser that puts safety first and has to run well with 2 GB of memory: a Slint interface over an offscreen-rendered Chromium (CEF, via `cef-rs`). One Rust binary crate, edition 2024, MSRV 1.88, GPL-3.0-only.

## Commands

```sh
cargo build                    # first build downloads CEF (~1.5 GB) into target/cef
cargo run -- --disable-gpu     # flags: URL…, --profile <id>, --app <url>
cargo clippy --all-targets     # must be warning-free
cargo test
cargo test <name_substring>    # one unit test (no lib target, so no --lib)
cargo test --test segmented_download <name>   # one download-engine integration test
cargo test -- --ignored        # the test that needs the network
dbus-run-session -- cargo test --release --locked   # what CI runs
tests/attacks/run.py target/debug/caliburn          # hostile pages against a real Caliburn
tests/attacks/run.py target/debug/caliburn --space  # the same inside a second space
tests/spaces/run.py target/debug/caliburn           # pages and an extension look for things of another space
tests/spaces/places.py target/debug/caliburn        # pages and an extension try to get at a site that has a space of its own
tests/keyring/run.py target/debug/caliburn          # a locked, refused and opened keyring; needs gnome-keyring and gcr, not on GitHub
tests/memory/run.py target/release/caliburn         # a video and more tabs in 1100 MB; also with --spaces
tests/laptop/run.py target/release/caliburn         # start, motion, rest and memory on a real desktop (Hyprland or Sway), not on GitHub
```

- **Do not run `cargo fmt`.** The code is deliberately written wider than rustfmt's defaults and there is no rustfmt config; it would rewrite most of the tree.
- MPRIS tests skip silently without a D-Bus session bus.
- To try a build without touching the real profile, point `HOME` and `XDG_{CONFIG,DATA,CACHE}_HOME` at temporary folders. A second start on the same profile only hands its URL to the running Caliburn. Build before changing `HOME`, or rustup stops working.

## Safety rules

These are decisions, not defaults. Do not weaken one to save memory, to make a site work or to make a test pass.

- Chromium never runs without its sandbox (`main::refuse_without_sandbox`). There is no switch for it.
- No public page opens over http without the user's yes (`sites::plain`, `cef_engine/insecure.rs`).
- Nothing Caliburn downloads by itself is run: no engine, no scriptlets, no helper programs.
- An address that a page chose is only fetched with `system::net::public_client`, never with `plain_client`.
- A picture that others made is only unpacked with limits, by `system::pictures` or the `image` crate, never by Slint: an SVG can make Slint's loader open any file on the computer. Caliburn draws no SVG from outside. Chromium does, in the process of the page it came with (`cef_engine/icon.rs`).
- A secret is never written next to what it opens. Without a keyring or a master password the vault refuses to save.
- Chromium only starts once the keyring is open or the user chose to go on without it (`main::open_keyring`). With a keyring that stays locked, Chromium saves cookies with a key that everybody knows and deletes those it cannot read.
- A page of Caliburn's own may only make the calls listed in `app::api::may_call`. Add to that list only what the page needs.
- The DevTools pipe exists only if an extension is installed (`Launch::extensions`).
- A site the user does not know runs without the just-in-time compiler (`Sites::trusts`). Only the user can make a site known: with a bookmark, a login or the switch in the site panel. Hosts where anybody can publish do not go into `well_known.rs`.
- The sign that a page records (`App::sync_recordings`) depends on nothing but Chromium's report. It is there in full screen, in an app's window, over the cards and with another tab in front; no setting, page or mode of the island takes it away. What is unclear is shown, not left out (`Recording::seen`).
- Nothing goes from one space to another except what `### Spaces` below calls shared. Everything that is kept or asked for on behalf of a page names its space. A page, a script or an extension never opens anything in another space by itself, also not by a redirect after something the user asked for (`View.asked`). What the user opens from a page over there arrives as from a foreign site (`Start.outside`).
- What a script or a page says about itself (its address, its origin) is not evidence. Use what Chromium reports (`cdp::Frames`).

## Release

The version lives in `Cargo.toml` and `Cargo.lock` (the README's packaging examples repeat it). Pushing a `v<version>` tag runs `.github/workflows/release.yml`, which fails if tag and `Cargo.toml` differ or `CHANGELOG.md` has no section for the version, then builds tarball, deb, rpm and Arch packages with the `scripts/` also usable locally.

The CEF version is pinned in `Cargo.toml` (`cef`, `cef-dll-sys`) and in `build.rs` (`CEF_VERSION`); change them together.

`vendor/smithay-clipboard` is a patched copy that provides Wayland file drag and drop; read its `PRISM.md` before updating Slint.

## Architecture

### Processes and threads

`main` first checks whether it is a Chromium subprocess (`cef_engine::run_subprocess`); nothing may come before that. Each profile is its own process with its own database and Chromium data. Inside one process there are at most one browser window plus one per installed web app (`app/windows.rs`).

Three thread worlds, crossed only in these ways:

| From → to | How |
|---|---|
| anything → Slint thread (`app/`) | `cef_engine::emit(EngineEvent)`, handled in `app/engine_events.rs`; or `on_ui_thread` / `on_view` / `on_every_window` |
| anything → CEF UI thread | `cef_engine::on_ui`, `View::with_host` |
| anything → background | `services::get().runtime` (tokio) |

`main::end_with_session` replaces Chromium's signal handlers, which end the program before the last cookies are saved.

Never call back while a list is locked (`lock(&list).drain()`, `if let Some(f) = lock(&list).remove(..)`): take it out first.

CEF runs its own UI thread (`multi_threaded_message_loop`); CEF callbacks are in `cef_engine/client.rs`. Some run on CEF's IO thread and must not block.

### Shared state

`services::get()` holds everything per profile that crosses threads: database, config, adblock, sites, vault, userscripts, extensions, downloads, media.

- `services::db()` is a mutex guard. In `match` and `if let` it lives until the end of the block, so locking it again inside deadlocks. Bind the result first. Take it after, not before, other locks.
- In `app/`, `RefCell`s follow: borrow, copy out, release, then call into the UI or elsewhere.
- Change settings through `set_config` / `update_config`, which persist and apply them live. A new setting needs a serde default and, if bounded, a clamp in `Config::normalized`.
- Storage is SQLite (`<profile>/caliburn.db`); raise `SCHEMA_VERSION` in `storage/db.rs` when the schema changes.

### Spaces

- A space is a Chromium profile with a folder of its own: `chromium/Default` for the first, `chromium/Space-<n>` for the others. Numbers are never used again. `src/spaces.rs` has the list, `cef_engine/contexts.rs` the storage of each. A space opens when it is first needed and stays open until Caliburn is closed.
- Before its first page a space learns all rules (`Sites::teach`) and gets its extensions. To change something for all, use `contexts::every`: those that are not open learn it when they open. `tests/attacks/run.py --space` runs every attack in a second space.
- Own: cookies and site data, tabs, history and what is suggested from it, home screen, the choice to have extensions, what userscripts store, what a site may do after asking (location, notifications, devices). Shared: bookmarks, passwords, settings and what is set in the site panel, downloads, site icons. In the settings table the first space has the plain key, the others `key@<n>`; a table that holds something for each space has a column `space`, and `delete_space` names it.
- Seen from every space on purpose: what plays (the media widget and the island control sound from anywhere) and what records.
- Chromium alone knows how the user answered a site that asked for its location or for notifications. `contexts::tidy` must leave that alone. What is taken back in the site panel is taken out of closed spaces at once (`contexts::ask_again`).
- `App::space` is the space in front, `Strip` holds the tabs of all of them (`all()`), `View.space` says where a page belongs. The camera's sign looks at all.
- The commands for extensions name no space. `contexts::in_space` tells Chromium which one is meant, one at a time, and checks it.
- `app/spaces.rs` is the list in the island, the form and the way between the cards (`ui/spaces.slint`). `app/assigned.rs` sends a site to its space: from `leave_for`, `open_tab` and `open_from_page` (the menu of a page) if the user asks for it, from `View::leads_elsewhere` if a page does. What nobody clicked for becomes an `Offer` at its tab: shown when that tab is in front and nothing else is open, once for each site until the user leads the tab elsewhere, and never in the window of an app. A new way to open an address has to go through one of these. A POST is never sent on; it arrives here, without the login. "Here instead" holds until Caliburn is closed (`Sites::stay`).
- A deleted space loses its logins at once and its folder when Caliburn closes, or at the next start (`spaces::sweep`).
- CEF crashes if it clears something and gets no callback (`contexts::Cleared`).

### Memory

`system/memory.rs` tells how much room there is (`Room`), from the computer's memory or from the limit of the control group Caliburn runs in. With 2 GB hidden tabs sleep after 20 seconds, when the memory is almost used up at once, else after the time in the settings (`app/tabs.rs`). A tab with sound, a call, a recording, a download or a half-filled form stays awake. After a change that costs memory run `tests/memory/run.py` with a release build.

### UI

Dialogs handle their keys with `DialogKeys` (`ui/theme.slint`): Tab stays inside, and the first choice for something that cannot be undone is no. A question that a page can bring up accepts a yes only if `App::calm` allows it (`app/prompts.rs`).

`ui/app.slint` is compiled by `build.rs`. The `Shell` global in `ui/state.slint` is the whole Rust ↔ Slint interface; callbacks are wired in `app/input.rs`. Lists (tabs, downloads, media cards) are `VecModel`s updated row by row, because replacing a model destroys animations, focus and drags.

### Rendering

Chromium draws off screen. `cef_engine/surface.rs` turns frames into Slint textures by one of three paths: dmabuf (GPU), pixel upload, or pixel buffers when there is no OpenGL.

### Glass

The address bar at the bottom (`ui/bar.slint`), the sheets that grow out of it (`Rising` in `ui/popovers.slint`) and the island at the top (`ui/island.slint`) are glass over the live page. Slint only says where the glass is: up to four rounded shapes (`GlassShape`) for each of the two pieces (`glass::Part`), gathered into a `Scene` before each frame. `app/glass` makes one picture for each piece from the page's newest frame, and Slint draws that under the icons and the text.

- `gpu.rs` and `glass.frag` draw it with OpenGL, inside Slint's own context: whatever they change there, they put back (`Kept`). `cpu.rs` draws the same without a lens where there is no OpenGL. Change the tints in both; the tests in `cpu.rs` hold the text to WCAG's 4.5 : 1 over any page.
- An idle window draws nothing. A frame of the page only counts if it changed near the glass (`View::painted`), and simple glass follows a video at 15 pictures a second. After a change here, measure an idle window and a page that moves elsewhere.
- The glass measures what is behind it (`Seen`) and gets thicker (`Scene::needed_hold`) until its text can be read. `Palette` holds the page's colours: `PageColors.edge` for the strip, `tint` for the glass. They are looked at when something near them has changed, at most four times a second.
- `Detail::Simple` (no lens) is for battery and for graphics without a card, `None` for `glass = "off"`; `App::choose_glass` decides.
- The bar covers the end of the page. `bottom.js` asks whether something there has to stay visible, such as the text field of a chat; then the page ends above the bar (`Pane.docked`).
- Positions that move with an animation belong into Slint. Colors that follow the page (`Glass.ink`) turn over with two limits, so that they do not flicker.

### The island

- `ui/island.slint` is one shape on its way between a few: at rest, open, a drop, the way back from the cards, a panel. Which one is wanted follows from what is true now (`is-open`, `is-panel` …); springs without a bounce (`Motion.calm`) take it there, so it may turn round at any time. Do not start animations by hand.
- Each tab is one element for all of these. `TabRow.seat` is its place at rest (`Strip::seats`), the layout its place when open.
- Whatever can be clicked in the island can be reached with the keyboard: `Island.step` and `press` count the stops. Add new buttons there.
- Two things to tell at once: the camera's light always takes the second drop, a download takes it from music.
- What moves away under a pointer that rests is not told so by Slint. Use `Shell.pointer-x`, not `has-hover`, for what has to be right then.
- `app/island.rs` finds out what there is to tell. A warning (`Alarm`) stays until it is answered, and until then `page_has_keyboard` is false. `lookalike.rs` finds false names; `well_known::OFTEN_FAKED` is only compared with and gives a site nothing.
- While the page is read (`Shell.small`), the bars at the top go away with the page: `page-top` moves, and the page is resized once.
- `CALIBURN_TEST_CAMERA=1` gives pages a moving picture in place of the camera.

### Tab cards and turning pages

- `ui/cards.slint` shows all tabs as cards. It is one picture seen from near or far: `t` goes from 0, where the active card fills the window and is the page, to 1, where all cards are in sight. So it can turn round at any time, and nothing has to be handed over between a page and its card.
- `app/cards.rs` deals the cards (which card lies in which cell) and keeps their pictures. A tab's picture (`Tab.picture`) is a small JPEG in memory, taken when the tab leaves the front (`Surface::small`); it is never written to the disk, and `may_be_kept` names the pages that get none. Only cards in sight are unpacked.
- `App::put_in_front` is the one way to another tab. It starts the turn (`turn_to`): `PageTurn` in `ui/page.slint` moves two pictures over the pages while the new page is already in use. What is still in sight needs its surface, so `App::turned` holds it until the turn is over, even if the tab is asleep or closed by then.
- The glass follows both: `Scene.turn` says how far each page is from its place.
- `appearance.tab_layout` moves the tabs from the island into a list at the side; the cards are always there.
- `CALIBURN_FRAMES=1` prints how long each frame took. Look at it after a change to an animation. What costs most is anything whose size changes and that has to be blurred or cut to shape, such as `drop-shadow` (hence `cards::shadow`) and `clip` with round corners. Such a clip needs a texture as large as everything inside it that is in the window, not as large as itself: put a plain `clip: true` around it if its content is bigger (`Panel` in `ui/home.slint`). The first frame with something new in it is slow; draw it before anything moves (`cards-ready`).

### The home screen

- A new tab is no page. `caliburn://newtab` is only its name in the strip (`Tab.is_home`): there is no `View` until the first address, and an empty document (`cef_engine/history.rs`, `home()`) stands for it in Chromium's back stack. That address holds a secret of this run, so no page can go there. An `about:` page that is there already never goes to it (`App::lead_home`): it would stay the same document, and the page that opened it could read the secret.
- A web app's window has no home screen; going home closes it. So there is only one `Desk` in a profile that saves.
- `Tab.cover` says what is seen while the first page is on its way: the home screen (`Home`) or the icon that grew (`Icon`). `page_began`, `load_ended` and `came_home` in `app/tabs.rs` take it from there. Chromium reports no address for its own error pages; `View.failed` does that.
- `Home` in `ui/homestate.slint` is the whole Rust ↔ Slint interface. `ui/home.slint` has the grid, `ui/widgets.slint` a face for each widget, `ui/homesheets.slint` the two sheets.
- `app/home/store.rs` is what is kept (one JSON setting for each space, saved 600 ms after the last change and when Caliburn closes), `grid.rs` puts it into cells and pages, `widgets.rs` finds out what the widgets tell. A widget that is not on a page in sight costs nothing: `App::look_at_widgets` knows which kinds are, fills those that come, and stops the timer without any.
- What is stored is never lost without a word: what cannot be read stays under a second key, and after an error of the database nothing is saved.
- A new widget is a `Kind` in `store.rs`, a face in `widgets.slint` and a line in the table of `App::fill`; `Kind::WIDGETS` puts it into the gallery, and the compiler asks for the rest.
- Things only glide after a change (`Home.gliding`), never while the window is resized.
- The wallpaper is made once for a size and colour (`wallpaper.rs`). Words on a user's own picture get plates; the tests hold them to WCAG's 4.5 : 1.
- Nothing goes out by itself: no weather before the user asks, no icon of a site that the user has never been to (`App::ask_for_icon`). The cache of icons (`system/favicons.rs`) holds only PNGs that Caliburn made itself.

### `caliburn://` pages

HTML/JS in `ui/pages/`, embedded with `include_str!` (rebuild after editing) and served by `app/internal.rs`; a new page is an entry in `PAGES` there. Pages call `caliburn://<page>/api/<call>`, answered on a worker thread by `app/api.rs`. Access control (frame origin plus a token per page and run) is in `cef_engine/pages.rs`, and what each page may call in `app::api::may_call`; the CSP there forbids inline scripts.

### Getting code into web pages

- `cef_engine/cdp.rs`: per-page DevTools session that registers Caliburn's content script (`extensions/content.js` ↔ `content.rs`, in an isolated world), userscripts and user styles (`extensions/userscripts/`).
- `extensions/shim.js` ↔ `bridge.rs`: what installed extensions ask of Caliburn, over `caliburn-bridge://` (`caliburn://` is display-isolated, so they cannot fetch it). The caller is CEF's request initiator; custom schemes get no `Origin` header, and service workers' requests only reach the second request context made in `pages::register`. A changed shim reaches installed extensions through `crx::refresh` plus a disable/enable to re-register the worker.
- `cef_engine/pipe.rs`: browser-wide DevTools over `--remote-debugging-pipe` (fds 3/4), the only way to load Chrome extensions at run time (`extensions/manager.rs`). Closed when no extension is installed, so the first one starts with the next launch.
- `hid/`: Caliburn's own `navigator.hid`, since CEF has no device chooser off screen.

### Desktop notifications

Chromium sends web notifications over D-Bus itself. `cef_engine/branding.rs` makes them Caliburn's: `CHROME_DESKTOP` (set in `main` before any thread) gives the desktop entry, a `ResourceBundleHandler` gives the name and the logo. The logo has to be a Lottie image (`assets/icons/caliburn-64x64.lottie.json`, redraw it when `caliburn.svg` changes), because Chromium ignores a PNG there. Its resource number `LOGO_ID` belongs to the pinned CEF version; a unit test checks it. Remove `CHROME_DESKTOP` from the environment of other programs Caliburn starts.

CEF drops a page's `window.focus()`. `extensions/focus_hook.js` reports it, and if `system/notifications.rs` saw a notification clicked just before, `App::come_forward` shows the tab and takes the focus with the click's activation token (`system/activation.rs`). A service worker's `clients.focus()` is not covered.

### Downloads

Two transfer paths behind `downloads::Downloads`. Chromium handles everything by default. For large `GET` downloads from servers that serve byte ranges, `downloads/native.rs` cancels Chromium's stream and runs `downloads/segmented.rs`, carrying over cookies (read from CEF, never stored), `Referer` and `User-Agent`. Partial files are `<name>.caliburnpart` with resume data in `.caliburnpart.meta`; a download interrupted by a restart stays resumable.

`segmented.rs` must not use `crate::`: `tests/segmented_download.rs` compiles it on its own with `#[path]`.
