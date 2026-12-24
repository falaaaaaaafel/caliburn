//! Sites that run at full speed from the start.
//!
//! Large services whose own code can be expected to behave, and that are hardly usable without the
//! compiler. Hosts where anybody can put pages (github.io, blogspot.com, pages.dev …) do not belong
//! here; the public suffix list keeps them apart from their owners (see `sites::site_of`).

pub const WELL_KNOWN: &[&str] = &[
    // Search, mail, office
    "google.com", "gmail.com", "bing.com", "duckduckgo.com", "brave.com", "startpage.com", "ecosia.org", "proton.me", "office.com", "live.com",
    "microsoft.com", "microsoftonline.com", "sharepoint.com", "cloud.microsoft", "icloud.com", "apple.com", "notion.so", "figma.com", "canva.com", "dropbox.com",
    // Video, music
    "youtube.com", "youtube-nocookie.com", "netflix.com", "spotify.com", "twitch.tv", "vimeo.com", "disneyplus.com", "primevideo.com", "vidio.com", "soundcloud.com",
    // People
    "whatsapp.com", "instagram.com", "facebook.com", "messenger.com", "threads.com", "telegram.org", "x.com", "reddit.com", "discord.com", "linkedin.com",
    "tiktok.com", "pinterest.com", "signal.org", "bsky.app",
    // Calls
    "zoom.us", "zoom.com", "webex.com", "jit.si",
    // Work and knowledge
    "github.com", "gitlab.com", "codeberg.org", "stackoverflow.com", "wikipedia.org", "wikimedia.org", "archlinux.org", "cachyos.org", "mozilla.org", "openstreetmap.org",
    "claude.ai", "claude.com", "chatgpt.com", "openai.com", "huggingface.co",
    // Shops
    "amazon.com", "tokopedia.com", "shopee.co.id", "ebay.com", "aliexpress.com",
];
