# Caliburn

[![Tests, attacks and memory](https://github.com/falaaaaaaafel/caliburn/actions/workflows/check.yml/badge.svg)](https://github.com/falaaaaaaafel/caliburn/actions/workflows/check.yml)

A web browser for Linux, written in Rust, that puts your safety first and still runs on a laptop with 2 GB of memory.

> **Early development.** There is no release yet. What is listed under "Works today" is in the code and tested; everything else is a plan.

Caliburn draws its interface with [Slint](https://slint.dev) over an offscreen-rendered Chromium ([CEF](https://github.com/chromiumembedded/cef), through [cef-rs](https://github.com/tauri-apps/cef-rs)). It is made for Wayland first, and also runs on X11.

## Works today

**Safety**

- **Attacked by its own tests.** [`tests/attacks`](tests/attacks/run.py) opens hostile pages in a real Caliburn that try to get out, to spy, to track and to trick you. All 31 checks pass, in the first space and in a second one.
- **A yes cannot be stolen.** A question from a page takes a yes only after half a second of calm, so a page that makes you hammer on Enter or click twice gains nothing.
- **No sandbox, no browser.** Where the system does not allow Chromium's sandbox, Caliburn explains how to allow it and does not start. There is no switch to go on without it.
- **Encryption, or your permission.** Every public site is asked for https. If that fails, Caliburn stops and asks; it never falls back in silence. Your answer counts for that site until you close the browser.
- **Unknown sites run with less.** Until you bookmark a site, save a login there or say that you trust it, its JavaScript runs without the just-in-time compiler, the part of Chromium that attackers use most. It also may not ask for things like notifications, MIDI or your fonts. Large well-known sites run at full speed from the start.
- **Whoever watches you is seen.** While a page uses the camera, the microphone or the screen, a light hangs beside the island: while you read, in full screen, in another tab. No page and no setting can hide it. Click it to see which site it is, and to stop it; then the page ends, and has to ask again.
- **Screen recording is asked for separately**, every time, and never remembered along with the camera or microphone.
- **A false name is called out.** `paypa1.com`, `paypal.com.example.net`, a Cyrillic letter in between: if an address looks like a site you know but is not, the island says so, and nothing you type reaches the page until you have answered. This happens on your computer; no address is sent to anybody. It reads names only: a copy of a bank under a name of its own is not found yet.
- **Extensions do not exist until you add one.** Chromium's interface for loading them is closed until then. A new version that wants to do more has to ask you again.
- **A vault that is never left open.** Logins are sealed with AES-256-GCM. The key lives in your keyring or behind a master password (Argon2id); without either, nothing is saved.
- **Your sign-ins are sealed as well.** The cookies that keep you signed in are encrypted with a key from your keyring. If the keyring stays locked, Caliburn asks you before it opens anything, instead of quietly saving them without that key.
- **No code from outside.** Caliburn runs no program and no script that it downloaded on its own. The filter lists it updates contain rules only. The one exception is Widevine, the module for protected video: if no copy is installed, Chromium itself fetches the signed one from Google.
- **The home network is off limits.** What a page can make Caliburn download (icons, cover art) cannot come from your router, your printer or this computer.
- **An icon is not trusted either.** A vector icon can ask for files on your computer or for hours of work. Only Chromium draws those, inside its sandbox; everything else is unpacked with limits.
- **Every built-in page has its own key**, good for its own work only. A hole in the reader does not lead to your passwords.

**Spaces**

- One browser, several lives: work, family, the bank. Each space has its own logins, cookies and site data, its own tabs and history, and a home screen of its own. Bookmarks, saved passwords and settings are shared.
- The wall between them is Chromium's own: each space is a profile with a folder of its own. [`tests/spaces`](tests/spaces/run.py) tries to get over it with pages, an embedded tracker and an extension, and finds nothing.
- With more than one space, a small coloured sign stands in the island. Click it for the list, or press `Ctrl+Alt+S`; `Ctrl+Alt+1` to `9` goes straight to one. Over the cards, two fingers to the side turn to the next space.
- A site can always open in one space: choose it in the site panel. A link to your bank then opens in the space of the bank, and the island tells you, with a button to undo it.
- The page with that link gains nothing. What it opens over there counts as coming from a foreign site, so cookies that are meant to stay at home stay at home. Without a click, no page, script or extension opens anything over there; you are asked.
- Extensions run in a space only if you let them, and see nothing of the other spaces.
- If a page in another space uses the camera or the microphone, the light says so in the space you are in.
- Delete a space, and its logins, history and tabs are gone.

**Liquid Glass**

- The address bar is a drop of glass at the bottom that floats over the live page: it blurs and bends what is behind it, shrinks while you read, and turns bright or dark with the page.
- The tabs are a second drop at the top, an island in the colour of the page. The strip behind it takes the colour of the page's upper edge, as if the page went on.
- Words on the glass stay readable over any page: it measures what is behind it, and gets thicker where that is not enough.
- Menus and panels grow out of the island and the bar, and every move can be interrupted half way.
- It costs nothing while nothing moves. On battery or without a graphics card the glass gets simpler by itself; both the glass and the animations can be turned off.
- Where a page needs its lower edge, such as the text field of a chat, the page ends above the bar.

**Tabs**

- At rest, the island shows the tab you are on and its neighbours. Under the pointer it opens to all of them; while you read it shrinks to a small drop and leaves the window to the page.
- It also tells what is going on. Music and downloads live in it, and open into their panels. If there are two things to tell, a second drop comes off the first.
- Click the tab you are on, or pull the island down with two fingers, and all tabs lie side by side as cards. The page you are on shrinks into its card, and the card you choose grows into the page; you can turn round half way.
- Drag a card to move it, type to search, or use the arrow keys. `Ctrl+Shift+A` opens the cards, too.
- `F6` takes the keyboard from the page to the address and to the island, `Shift+F6` the other way round. In the island the arrows change tabs, and Tab goes on to the signs and buttons.
- Two fingers to the side on the address bar turn to the tab beside this one. A new tab rises from below, a closed one falls away.
- A sleeping tab keeps a small picture of itself, so its card is never empty. The pictures stay in memory and are gone when you close Caliburn. The page with your passwords never gets one.
- If you like a list at the side better, choose it in the settings.

**Home screen**

- A new tab is a home screen with icons and widgets, like the one on a phone. Caliburn draws it itself. It is no web page, so it needs no process of its own, and no page or extension can read or change it.
- Drag things where you want them, pull a widget's corner to make it larger, and turn to further pages with two fingers.
- An icon grows into its page, and going back shrinks the page into its icon.
- Widgets: clock and world clock, calendar, weather, notes, tasks, a focus timer, music from any tab, downloads, recently closed tabs, sites you often visit, and Caliburn itself (memory used, trackers blocked, tabs asleep).
- Nothing goes out without you. Clock, calendar, notes, tasks and timer work without the internet, and what you write stays in your profile on this computer. The weather is off until you ask for it; then [Open-Meteo](https://open-meteo.com), a free service without an account, learns the city and, like any site, your IP address.
- The background is made from your colour, one of four others, or a picture of your own. Words stay readable on all of them.
- The arrow keys walk through everything, `Ctrl` with an arrow moves it, Enter opens it, and typing starts a search.

**2 GB of memory**

- On a computer with 2 GB, only the tab in front stays awake, plus those with sound, a call or a download. The others sleep 20 seconds after you leave them, or at once if the memory runs out. A tab with a half-written text stays awake.
- [`tests/memory`](tests/memory/run.py) proves it on every change: Caliburn gets 1100 MB, what a light desktop leaves of 2 GB, and no swap.

| In 1100 MB | |
|---|---|
| A 720p video and four sleeping tabs | about 630 MB |
| The same, spread over three spaces | about 660 MB |
| Most used, while five heavy tabs opened | up to 1065 MB |
| Frames dropped by the video, without a graphics card | none of 299 |
| A sleeping tab is back after | 0.3 to 0.4 s |
| Ten more tabs, one after another | all open, nothing ended by Linux |

The pages are made up, but as heavy as real ones. They come from the same computer, so on the internet a tab needs longer to come back. Measured on four cores of a cloud server on 25 December 2026; numbers from a real 2 GB laptop will follow.

**Everyday use**

- Ad, tracker and cookie-banner blocking with Brave's filter engine
- Profiles, encrypted backups, and import from Firefox, Chrome and Brave
- Chrome Web Store extensions, userscripts and user styles
- Split view, sleeping tabs, reader, installable web apps
- Downloads over several connections, with resume
- Protected video and music (Widevine L3) with the module of an installed Chrome-family browser

## Planned

Encrypted DNS, more phishing protection that works on your computer alone, a bank mode, and Tor spaces.

## Build

You need Rust 1.88 or newer, `clang`, `cmake`, `pkg-config` and the development packages of GTK 3, Wayland, xkbcommon, fontconfig, NSS and ALSA. The exact list for Ubuntu is in [`.github/workflows/release.yml`](.github/workflows/release.yml).

```sh
cargo build --release
```

The first build downloads Chromium (about 1.5 GB) from the CEF project.

## H.264 and AAC

The stock CEF build plays VP9, AV1, Opus, FLAC and MP3, but not H.264 or AAC. [`scripts/build-cef-proprietary.sh`](scripts/build-cef-proprietary.sh) builds Chromium with both; that takes a strong computer and several hours. Caliburn does not download such a build from anyone.

## Report a security problem

Please do not open a public issue. Use **Security → Report a vulnerability** on this repository.

## Where it comes from

Caliburn started from [Prism](https://github.com/egehansimarikk/prism) 0.1.10 by egehansimarikk and contributors, a Linux browser with the same foundation. The engine integration, the profiles, the importer, the downloads and much more are their work.

## License

[GPL-3.0-only](LICENSE), like Prism. The bundled filter lists have licenses of their own; see [`assets/filters/README.md`](assets/filters/README.md).
