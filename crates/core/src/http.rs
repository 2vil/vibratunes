//! The app's one outbound HTTP client.
//!
//! There used to be six of these inside `src-tauri` (orchestrator, PoToken, cipher fetcher, cipher
//! config, lyrics, and Last.fm twice), each built from its own `Client::builder()`. `reqwest` pools
//! connections and holds its TLS config per client, so that was six rustls configs, six connection
//! pools and six sets of idle sockets to the same handful of Google hosts.
//!
//! Everything the separate clients were configured for (a User-Agent, a timeout) is per-request
//! state, so it moved to the call sites. The User-Agent is deliberately NOT a default here: what
//! YouTube serves for `player.js` depends on it, so it should be visible at the fetch rather than
//! inherited from somewhere else and quietly lost in a later edit.
//!
//! `crates/innertube` keeps its own client on purpose. It is the other side of the transport
//! boundary (context/11) and it configures a proxy per session, which is client-level state.

use std::sync::{Arc, OnceLock, RwLock};

/// Desktop Chrome. YouTube serves the web `player.js` and the BotGuard endpoints against this, so
/// the cipher fetcher and the PoToken minter both send it.
pub const WEB_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

static PROXY: RwLock<Option<String>> = RwLock::new(None);

/// The shared client lives behind a lock so [`set_proxy`] can swap it live: the embedded WireGuard
/// tunnel (`tunnel.rs`) toggles the proxy at runtime, and every client built off this module must
/// follow within the same session. `reqwest::Client` snapshots proxy config at build time, so a
/// change means building a new one; the `Arc` keeps handing out something stable between swaps.
static CLIENT: OnceLock<RwLock<Arc<reqwest::Client>>> = OnceLock::new();

fn client_slot() -> &'static RwLock<Arc<reqwest::Client>> {
    CLIENT.get_or_init(|| RwLock::new(Arc::new(build_client(None))))
}

fn build_client(proxy: Option<&str>) -> reqwest::Client {
    // No default User-Agent and no default timeout: both are set per request, by the callers
    // that actually need them.
    let mut b = reqwest::Client::builder();
    if let Some(p) = proxy {
        match reqwest::Proxy::all(p) {
            Ok(proxy) => b = b.proxy(proxy),
            // Scheme only: the URI can carry credentials in its userinfo, and this lands in
            // vibratunes.log, which is what users attach to bug reports.
            Err(e) => {
                let scheme = p.split_once("://").map_or("(none)", |(s, _)| s);
                tracing::warn!(scheme, "unusable proxy setting, going direct: {e}")
            }
        }
    }
    b.build().unwrap_or_default()
}

/// Point the shared client at a proxy. Reads the `proxy` setting once during setup, and again
/// whenever the embedded WireGuard tunnel toggles (`tunnel.rs`): the swap is live, so requests made
/// after this go through the new route (in-flight ones keep the client they were built on).
///
/// The `proxy` setting used to reach `crates/innertube` alone, which left player.js, the BotGuard
/// endpoints, lyrics and the music-video proxy going direct (#241).
pub fn set_proxy(proxy: Option<&str>) {
    let p = proxy.map(str::trim).filter(|p| !p.is_empty());
    *PROXY.write().unwrap() = p.map(str::to_owned);
    let built = Arc::new(build_client(p));
    *client_slot().write().unwrap() = built;
}

/// Whether [`client`] is pointed at a user proxy. mpv gets the same setting as its `http-proxy`
/// (#241), and ffmpeg would send a loopback URL through it, so the audio proxy has to stand down
/// when this is set. See `state::mpv_stream_url`.
pub fn has_proxy() -> bool {
    PROXY.read().unwrap().is_some()
}

/// The proxy setting itself, for an mpv built after startup (the Recap's preview player). Cloned:
/// the setting can change while the app runs, so no borrowed `&'static str` is on offer.
pub fn proxy() -> Option<String> {
    PROXY.read().unwrap().clone()
}

pub fn client() -> Arc<reqwest::Client> {
    client_slot().read().unwrap().clone()
}

/// Whether YouTube Music answers at all. Any status counts, only getting no reply means the
/// network is down.
pub async fn network_reachable() -> bool {
    client()
        .head("https://music.youtube.com/")
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await
        .is_ok()
}

/// Waits about a minute for [`network_reachable`], probing again on a backoff. Returns false if
/// the network never came up.
pub async fn wait_for_network() -> bool {
    for delay in [0, 2, 4, 8, 15, 30] {
        tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
        if network_reachable().await {
            return true;
        }
    }
    false
}
