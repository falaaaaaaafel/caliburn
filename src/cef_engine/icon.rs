//! Icons that Chromium draws. An SVG is a small program, and a few letters of it can ask for any file or
//! for hours of work. So it is drawn where the page itself lives, in a process behind the sandbox, and only
//! pixels come out.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use cef::*;
use image::RgbaImage;
use tokio::sync::oneshot;

use super::View;
use crate::system::{pictures, tab_icons};

/// The longer side of what comes, for the home screen and for apps.
const SIDE: u32 = 256;
const PATIENCE: Duration = Duration::from_secs(12);

type Answer = Arc<Mutex<Option<oneshot::Sender<Vec<u8>>>>>;

wrap_download_image_callback! {
    struct Drawn {
        answer: Answer,
    }

    impl DownloadImageCallback {
        fn on_download_image_finished(&self, _url: Option<&CefString>, _status: i32, image: Option<&mut Image>) {
            let Some(tx) = self.answer.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
            let (mut width, mut height) = (0, 0);
            let Some(png) = image.and_then(|image| image.as_png(1.0, 1, Some(&mut width), Some(&mut height))) else { return };
            let mut bytes = vec![0; png.size()];
            png.data(Some(&mut bytes), 0);
            drop(tx.send(bytes));
        }
    }
}

/// The icon at `url` as the page in `view`, which is on `page`, would see it.
pub async fn draw(view: &View, url: &str, page: &str) -> Option<RgbaImage> {
    if !tab_icons::page_may_show(url, page) {
        return None;
    }
    let (tx, rx) = oneshot::channel();
    let (answer, url): (Answer, _) = (Arc::new(Mutex::new(Some(tx))), url.to_string());
    view.with_host(move |_, host| host.download_image(Some(&url.as_str().into()), 1, SIDE, 0, Some(&mut Drawn::new(answer))));
    let png = tokio::time::timeout(PATIENCE, rx).await.ok()?.ok()?;
    tokio::task::spawn_blocking(move || Some(pictures::within(pictures::decode(&png)?, SIDE))).await.ok()?
}
