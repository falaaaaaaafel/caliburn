//! The picture behind the home screen: which one, and where the user's own is kept.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use slint::ComponentHandle;

use super::super::{App, later, model, on_ui_thread, windows};
use super::store::{self, Look};
use super::wallpaper::Wallpaper;
use crate::cef_engine::surface::Frame;
use crate::config::NewTabTheme;
use crate::spaces::{FIRST, SpaceId};
use crate::system::favicons;
use crate::ui::{Home, HomeTheme, PageColors};

const MOST_BYTES: u64 = 32 * 1024 * 1024;
const EXTENSIONS: [&str; 3] = ["png", "jpg", "webp"];
/// More pixels than this only cost memory.
const WIDEST: u32 = 1920;
/// The pictures to choose from are this wide.
const SAMPLE: u32 = 128;

/// What the wallpaper is made from. The same again gives the same picture.
#[derive(Clone, PartialEq)]
pub struct Wish {
    theme: NewTabTheme,
    accent: String,
    dark: bool,
    dim: f32,
    file: Option<(PathBuf, Option<std::time::SystemTime>)>,
}

impl Wish {
    fn of(look: &Look, accent: &str, dark: bool, dir: &Path) -> Self {
        let file = file_of(dir, look).filter(|_| look.theme == NewTabTheme::CustomImage);
        Self {
            theme: look.theme,
            accent: accent.into(),
            dark,
            dim: if file.is_some() { look.dim } else { 0.0 },
            file: file.map(|path| (path.clone(), std::fs::metadata(path).and_then(|m| m.modified()).ok())),
        }
    }

    fn accent(&self) -> (u8, u8, u8) {
        crate::config::parse_hex_color(&self.accent).unwrap_or((0x67, 0x50, 0xa4))
    }

    fn made(&self) -> Wallpaper {
        let theme = if self.theme == NewTabTheme::CustomImage { NewTabTheme::Default } else { self.theme };
        Wallpaper::made(theme, self.accent(), self.dark)
    }
}

/// The stored name is relative to the profile folder. Older versions stored an absolute path, which
/// `join` keeps as it is.
fn file_of(dir: &Path, look: &Look) -> Option<PathBuf> {
    look.picture.as_deref().map(|name| dir.join(name))
}

/// The name of a space's picture, but for its ending.
fn stem(space: SpaceId) -> String {
    if space == FIRST { "wallpaper".into() } else { format!("wallpaper-{space}") }
}

/// The image's bytes and file extension. The file name may lie, the signature does not.
fn read_image(path: &Path) -> Result<(Vec<u8>, &'static str)> {
    let size = std::fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?.len();
    if size > MOST_BYTES {
        bail!("The image is {} MiB; the limit is {} MiB.", size >> 20, MOST_BYTES >> 20);
    }
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    match favicons::sniff(&bytes) {
        Some((_, ext)) if EXTENSIONS.contains(&ext) => Ok((bytes, ext)),
        _ => bail!("This is not a PNG, JPEG or WebP image."),
    }
}

/// Keep a copy of `source` as `<dir>/<stem>.<ext>`, replacing the previous one. Returns the file name
/// to store. The new copy is written before the old one goes.
fn install(source: &Path, dir: &Path, space: SpaceId) -> Result<String> {
    let (bytes, ext) = read_image(source)?;
    std::fs::create_dir_all(dir)?;
    let stem = stem(space);
    let name = format!("{stem}.{ext}");
    crate::profiles::write_atomic(&dir.join(&name), &bytes)?;
    for other in EXTENSIONS.iter().filter(|e| **e != ext) {
        let _ = std::fs::remove_file(dir.join(format!("{stem}.{other}")));
    }
    let _ = std::fs::remove_dir_all(dir.join(stem)); // the layout before 0.3
    Ok(name)
}

/// Delete the copy.
pub fn forget(dir: &Path, space: SpaceId) -> std::io::Result<()> {
    let stem = stem(space);
    let _ = std::fs::remove_dir_all(dir.join(&stem));
    for ext in EXTENSIONS {
        match std::fs::remove_file(dir.join(format!("{stem}.{ext}"))) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
    }
    Ok(())
}

impl App {
    /// What is behind the icons of the space in front, and the colour it is made with.
    fn look(&self) -> (Look, String) {
        let settings = self.services.config().appearance.clone();
        match self.services.spaces.get(self.space()).filter(|space| space.id != FIRST) {
            Some(space) => (self.with_home(|home| home.look.clone()), space.color().into()),
            None => (Look::of(&settings), settings.accent_hex),
        }
    }

    fn wish(&self) -> Wish {
        let (look, accent) = self.look();
        Wish::of(&look, &accent, self.dark(&self.services.config()), &self.services.dir)
    }

    fn change_look(&self, space: SpaceId, change: impl FnOnce(&mut Look) + Send + 'static) {
        if space == FIRST {
            return self.services.update_config(|settings| {
                let mut look = Look::of(&settings.appearance);
                change(&mut look);
                look.put(&mut settings.appearance);
            });
        }
        if space == self.space() {
            self.with_home(|home| change(&mut home.look));
            self.home_changed();
            return self.hang_wallpaper();
        }
        // Its home screen went out of sight in the meantime.
        self.write(move |db| {
            let changed = store::Home::load(db, space).and_then(|mut home| {
                change(&mut home.look);
                home.save(db, space)
            });
            if let Err(err) = changed {
                eprintln!("caliburn: the background was not saved: {err:#}");
            }
        });
    }

    /// Bring the wallpaper in line with what was chosen.
    pub(super) fn hang_wallpaper(&self) {
        let wish = self.wish();
        if self.home.wish.borrow().as_ref() == Some(&wish) {
            return;
        }
        *self.home.wish.borrow_mut() = Some(wish.clone());
        if self.home.sheet() == 2 {
            self.show_backgrounds();
        }
        if wish.file.is_none() {
            return self.wallpaper_is(wish.made());
        }
        // Unpacking a photo takes a moment. Until then there is what the user knows already, or none.
        let id = self.id;
        self.services.runtime.spawn_blocking(move || {
            let Some((path, _)) = &wish.file else { return };
            let paper = Wallpaper::from_file(path, wish.dim, WIDEST).unwrap_or_else(|err| {
                eprintln!("caliburn: the background cannot be shown: {err:#}");
                wish.made()
            });
            windows::on_window(id, move |app| {
                if app.home.wish.borrow().as_ref() == Some(&wish) {
                    app.wallpaper_is(paper);
                }
            });
        });
    }

    fn wallpaper_is(&self, paper: Wallpaper) {
        let home = self.ui.global::<Home>();
        home.set_wallpaper(slint::Image::from_rgba8(paper.picture.clone()));
        home.set_glass(slint::Image::from_rgba8(paper.glass.clone()));
        home.set_dark(paper.dark);
        home.set_plates(paper.plates);
        let (light, night) = crate::palette::from_seed(&self.look().1);
        let accent = if paper.dark { night } else { light };
        home.set_accent(accent.primary);
        home.set_on_accent(accent.on_primary);
        *self.home.paper.borrow_mut() = Some(paper);
        self.clear_the_strip();
        for surface in 0..2 {
            if self.shows_home(surface) {
                self.glass_home(surface, false);
            }
        }
    }

    /// The strip above the page lets the wallpaper through, as much as its text can bear.
    pub(super) fn clear_the_strip(&self) {
        let plates = self.home.paper.borrow().as_ref().is_some_and(|paper| paper.plates);
        let clear = if !self.home.alone.get() { 0.0 } else if plates { 0.45 } else { 1.0 };
        self.ui.global::<PageColors>().set_clear(clear);
    }

    /// The glass over a pane shows the wallpaper or, if `icon`, the colour an icon grows with.
    pub(in crate::app) fn glass_home(&self, pane: usize, icon: bool) {
        let picture = if icon { self.home.splash.borrow().clone() } else { self.home.paper.borrow().as_ref().map(|paper| paper.behind.clone()) };
        let scale = self.ui.window().scale_factor();
        let (x, y) = self.pane_origin(pane);
        self.glass.panes_are_at(self.ui.get_page_x() * scale, self.ui.get_page_y() * scale);
        match picture {
            Some(picture) => self.glass.set_wallpaper(pane, Frame::Pixels(picture), x * scale, y * scale),
            None => self.glass.set_page(pane, None, None),
        }
    }

    // ---------------- Choosing one ----------------

    /// The sheet with all of them.
    pub(super) fn show_backgrounds(&self) {
        let ((look, _), wish) = (self.look(), self.wish());
        let made = NewTabTheme::ALL.into_iter().filter(|theme| *theme != NewTabTheme::CustomImage).map(|theme| HomeTheme {
            id: theme.id().into(),
            name: name_of(theme).into(),
            picture: slint::Image::from_rgba8(Wallpaper::draw(theme, wish.accent(), wish.dark, SAMPLE)),
        });
        let home = self.ui.global::<Home>();
        let own = file_of(&self.services.dir, &look);
        let paper = self.home.paper.borrow();
        let shown = paper.as_ref().filter(|_| wish.file.is_some()).map(|paper| slint::Image::from_rgba8(paper.behind.clone()));
        let custom = HomeTheme { id: "custom".into(), name: "Your picture".into(), picture: shown.unwrap_or_default() };
        home.set_has_picture(wish.file.is_some());
        home.set_themes(model(made.chain([custom]).collect()));
        home.set_theme(if wish.file.is_some() { "custom" } else { look.theme.id() }.into());
        home.set_dim(look.dim);
        drop(paper);
        // One that was chosen before is kept, though another background is shown.
        if let Some(path) = own.filter(|_| wish.file.is_none()) {
            let id = self.id;
            self.services.runtime.spawn_blocking(move || {
                let Ok(paper) = Wallpaper::from_file(&path, 0.0, 2 * SAMPLE) else { return };
                windows::on_window(id, move |app| {
                    use slint::Model;
                    let home = app.ui.global::<Home>();
                    let themes = home.get_themes();
                    if let Some(row) = themes.iter().position(|theme| theme.id == "custom") {
                        home.set_has_picture(true);
                        themes.set_row_data(row, HomeTheme { id: "custom".into(), name: "Your picture".into(), picture: slint::Image::from_rgba8(paper.picture) });
                    }
                });
            });
        }
    }

    pub(super) fn choose_background(&self, id: &str) {
        let theme = if id == "custom" { NewTabTheme::CustomImage } else { NewTabTheme::from_id(id).unwrap_or_default() };
        if theme == NewTabTheme::CustomImage && !self.ui.global::<Home>().get_has_picture() {
            return self.choose_picture();
        }
        self.change_look(self.space(), move |look| look.theme = theme);
    }

    pub(super) fn darken_background(&self, dim: f32) {
        self.change_look(self.space(), move |look| look.dim = crate::config::clamp_dim(dim));
    }

    /// Ask the desktop for a picture; it goes on if one was chosen.
    pub(super) fn choose_picture(&self) {
        let (services, space) = (self.services, self.space());
        services.runtime.spawn(async move {
            let mut dialog = rfd::AsyncFileDialog::new().set_title("Choose a background").add_filter("Images", &["png", "jpg", "jpeg", "webp"]);
            if let Some(start) = dirs::picture_dir() {
                dialog = dialog.set_directory(start);
            }
            let Some(file) = dialog.pick_file().await else { return };
            let installed = install(file.path(), &services.dir, space);
            on_ui_thread(move |app| match installed {
                Ok(name) if services.spaces.exists(space) => app.change_look(space, |look| {
                    look.picture = Some(name);
                    look.theme = NewTabTheme::CustomImage;
                }),
                // The space was deleted while the user looked for a picture.
                Ok(_) => drop(forget(&services.dir, space)),
                Err(err) => app.error(&format!("{err:#}")),
            });
        });
    }

    /// Caliburn's copy goes; the user's own file stays where it is.
    pub(super) fn remove_picture(&self) {
        self.change_look(self.space(), |look| {
            look.picture = None;
            if look.theme == NewTabTheme::CustomImage {
                look.theme = NewTabTheme::Default;
            }
        });
        if let Err(err) = forget(&self.services.dir, self.space()) {
            return self.error(&format!("The picture could not be removed: {err}"));
        }
        self.show_backgrounds();
        self.toast("Your picture was removed.");
    }

    /// A photo takes a few megabytes. Without a home screen in any tab nobody needs it.
    pub(super) fn rest_wallpaper(&self) {
        later(Duration::from_secs(20), |app| {
            let in_use = app.home.visible.get() || app.cards.is_open() || app.strip.borrow().tabs.iter().any(|tab| tab.shows_home());
            let large = app.home.paper.borrow().as_ref().is_some_and(|paper| paper.picture.width() > paper.behind.width());
            if !in_use && large {
                app.home.wish.borrow_mut().take();
                app.home.paper.borrow_mut().take();
                app.ui.global::<Home>().set_wallpaper(slint::Image::default());
            }
        });
    }
}

fn name_of(theme: NewTabTheme) -> &'static str {
    match theme {
        NewTabTheme::Default => "Your colour",
        NewTabTheme::OledBlack => "Black",
        NewTabTheme::TonalGradient => "Glow",
        NewTabTheme::Midnight => "Midnight",
        NewTabTheme::ForestSlate => "Forest",
        NewTabTheme::CustomImage => "Your picture",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

    #[test]
    fn pictures_are_copied_into_the_profile_and_checked() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("photo.JPEG");
        std::fs::write(&source, PNG).unwrap(); // a PNG with a misleading name
        let profile = dir.path().join("profile");
        let name = install(&source, &profile, FIRST).unwrap();
        assert_eq!(name, "wallpaper.png");
        assert_eq!(std::fs::read(profile.join(&name)).unwrap(), PNG);
        // Choosing the installed copy again must not lose it.
        let again = install(&profile.join(&name), &profile, FIRST).unwrap();
        assert_eq!(std::fs::read(profile.join(again)).unwrap(), PNG);
        std::fs::write(&source, "hello").unwrap();
        assert!(install(&source, &profile, FIRST).is_err());
        assert!(profile.join("wallpaper.png").exists(), "a bad choice leaves the old picture");
        // A picture of another type replaces the old file instead of sitting beside it.
        std::fs::write(&source, b"\xff\xd8\xff\xe0\0\x10JFIF").unwrap();
        assert_eq!(install(&source, &profile, FIRST).unwrap(), "wallpaper.jpg");
        assert!(!profile.join("wallpaper.png").exists());
        // Each space has a picture of its own.
        assert_eq!(install(&source, &profile, 3).unwrap(), "wallpaper-3.jpg");
        forget(&profile, FIRST).unwrap();
        assert!(!profile.join("wallpaper.jpg").exists() && profile.join("wallpaper-3.jpg").exists() && source.exists());
        forget(&profile, 3).unwrap();
        assert!(!profile.join("wallpaper-3.jpg").exists());
        forget(&profile, FIRST).unwrap();
    }

    #[test]
    fn the_wallpaper_changes_with_what_it_is_made_from() {
        let dir = tempfile::tempdir().unwrap();
        let mut look = Look::default();
        let wish = |look: &Look, dark| Wish::of(look, "#2f6fe0", dark, dir.path());
        let first = wish(&look, true);
        assert!(first == wish(&look, true) && first != wish(&look, false) && first != Wish::of(&look, "#2a7f49", true, dir.path()));
        // The picture and how dark it is count only where it is shown.
        look.dim = 0.5;
        look.picture = Some("wallpaper.png".into());
        assert!(first == wish(&look, true));
        look.theme = NewTabTheme::CustomImage;
        let own = wish(&look, true);
        assert_eq!((own.dim, own.file.as_ref().map(|(path, _)| path.clone())), (0.5, Some(dir.path().join("wallpaper.png"))));
        // An absolute path is of an older version.
        look.picture = Some("/somewhere/old.png".into());
        assert_eq!(wish(&look, true).file.map(|(path, _)| path), Some("/somewhere/old.png".into()));
    }
}
