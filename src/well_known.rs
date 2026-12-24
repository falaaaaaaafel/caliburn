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

/// Sites that others like to pass themselves off as, because there is money or an account behind them.
/// They are only compared with (see `lookalike`); being here gives a site nothing.
pub const OFTEN_FAKED: &[&str] = &[
    // Payment and money
    "paypal.com", "paypal.me", "stripe.com", "wise.com", "revolut.com", "visa.com", "mastercard.com", "americanexpress.com", "westernunion.com", "klarna.com",
    "binance.com", "coinbase.com", "kraken.com", "metamask.io", "blockchain.com", "indodax.com", "tokocrypto.com", "pintu.co.id",
    // Banks
    "klikbca.com", "bca.co.id", "bankmandiri.co.id", "bri.co.id", "bni.co.id", "btn.co.id", "bankbsi.co.id", "cimbniaga.co.id", "permatabank.com", "danamon.co.id",
    "jago.com", "seabank.co.id", "chase.com", "bankofamerica.com", "wellsfargo.com", "citibank.com", "capitalone.com", "hsbc.com", "barclays.co.uk", "santander.com",
    // Wallets, shops, transport
    "dana.id", "ovo.id", "gopay.co.id", "gojek.com", "grab.com", "linkaja.id", "shopee.com", "lazada.co.id", "bukalapak.com", "traveloka.com", "tiket.com",
    "booking.com", "airbnb.com", "walmart.com",
    // Post and offices
    "dhl.com", "fedex.com", "ups.com", "usps.com", "jne.co.id", "posindonesia.co.id", "pajak.go.id", "bpjsketenagakerjaan.go.id",
    // Accounts
    "yahoo.com", "adobe.com", "docusign.com", "okta.com", "lastpass.com", "bitwarden.com", "1password.com", "steamcommunity.com", "steampowered.com", "roblox.com",
    "epicgames.com", "playstation.com", "xbox.com", "snapchat.com", "wordpress.com", "cloudflare.com", "godaddy.com",
];
