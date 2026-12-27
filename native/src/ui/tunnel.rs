//! The embedded WireGuard tunnel (Settings ▸ Data and storage ▸ Network): the status the engine
//! pushes through `tunnel-status`, the imported config's display name (the config itself stays in
//! the database), and the toggle/import actions. The engine is `limusic_core::tunnel`.

use std::sync::Arc;

use gpui::{App, AppContext as _, Entity, Global, PathPromptOptions};
use limusic_core::state::AppState;
use limusic_core::tunnel::TunnelStatus;
use serde_json::Value;

use super::{nav, toast};
use crate::i18n::{t, tf};

pub struct Tunnel {
    state: Arc<AppState>,
    pub status: TunnelStatus,
    /// The imported `.conf`'s file name, for display only.
    pub conf_name: Option<String>,
    /// A picker or import is in flight: the Import button is disabled.
    pub importing: bool,
}

struct TunnelModel(Entity<Tunnel>);
impl Global for TunnelModel {}

pub fn init(state: &Arc<AppState>, cx: &mut App) {
    let status = state.tunnel.status();
    let conf_name = conf_name(state);
    let entity = cx.new(|_| Tunnel { state: state.clone(), status, conf_name, importing: false });
    cx.set_global(TunnelModel(entity));
}

pub fn model(cx: &App) -> Entity<Tunnel> {
    cx.global::<TunnelModel>().0.clone()
}

fn conf_name(state: &AppState) -> Option<String> {
    state.db.get_setting("warp_conf_name").filter(|n| !n.trim().is_empty())
}

/// `tunnel-status`: the engine changed state (toggle, watchdog rebuild, import swap).
pub fn on_event(name: &str, v: &Value, cx: &mut App) {
    if name != "tunnel-status" {
        return;
    }
    let Ok(status) = serde_json::from_value::<TunnelStatus>(v.clone()) else { return };
    sync(status, cx);
}

/// Mirror the engine's current status and config name into the model.
fn sync(status: TunnelStatus, cx: &mut App) {
    if let Some(entity) = cx.try_global::<TunnelModel>().map(|m| m.0.clone()) {
        entity.update(cx, |t, cx| {
            let name = conf_name(&t.state);
            let changed = t.status != status || t.conf_name != name;
            t.status = status;
            t.conf_name = name;
            if changed {
                cx.notify();
            }
        });
    }
}

/// Whether the switch reads as on: up, or on its way up.
pub fn is_on(status: &TunnelStatus) -> bool {
    matches!(status, TunnelStatus::Connected | TunnelStatus::Connecting)
}

/// The status line next to the toggle, in the window's language.
pub fn status_text(status: &TunnelStatus) -> String {
    match status {
        TunnelStatus::Off => t("settings.general.tunnel_status_off"),
        TunnelStatus::Connecting => t("settings.general.tunnel_status_connecting"),
        TunnelStatus::Connected => t("settings.general.tunnel_status_connected"),
        TunnelStatus::Failed { msg } => {
            tf("settings.general.tunnel_status_failed", &[("msg", msg)])
        }
    }
}

/// Flip the tunnel. The setting is written first, as the Tauri app's `set_setting` did: a failed
/// start leaves it on so the next launch retries, and the status line says why.
pub fn set_enabled(on: bool, cx: &mut App) {
    let st = nav::state(cx);
    st.db.set_setting("warp_enabled", if on { "true" } else { "false" });
    let entity = model(cx);
    entity.update(cx, |t, cx| {
        t.status = if on { TunnelStatus::Connecting } else { TunnelStatus::Off };
        cx.notify();
    });
    let job = limusic_core::rt::spawn(async move { st.tunnel.set_enabled(&st.db, on).await });
    cx.spawn(async move |cx| {
        let answer = job.await;
        let _ = cx.update(|cx| {
            // The status event carries the truth; reading it back covers a failure whose answer
            // lands before the event channel drains.
            sync(nav::state(cx).tunnel.status(), cx);
            if let Ok(Err(e)) = answer {
                toast::error(cx, e);
            }
        });
    })
    .detach();
}

/// Pick a WireGuard `.conf`, validate and store it in the engine, and live-swap a running tunnel.
pub fn import_config(cx: &mut App) {
    let entity = model(cx);
    if entity.read(cx).importing {
        return;
    }
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(t("settings.general.tunnel_import").into()),
    });
    entity.update(cx, |t, cx| {
        t.importing = true;
        cx.notify();
    });
    let st = nav::state(cx);
    cx.spawn(async move |cx| {
        let path = match picked.await {
            Ok(Ok(Some(paths))) => paths.into_iter().next(),
            _ => None,
        };
        let Some(path) = path else {
            let _ = cx.update(|cx| {
                let entity = model(cx);
                entity.update(cx, |t, cx| {
                    t.importing = false;
                    cx.notify();
                });
            });
            return;
        };
        let job =
            limusic_core::rt::spawn(async move { st.tunnel.import_config(&st.db, &path).await });
        let got = job.await.unwrap_or_else(|e| Err(e.to_string()));
        let _ = cx.update(|cx| {
            let st = nav::state(cx);
            let entity = model(cx);
            entity.update(cx, |t, cx| {
                t.importing = false;
                t.conf_name = conf_name(&st);
                cx.notify();
            });
            match got {
                Ok(name) => {
                    toast::success(cx, tf("settings.general.tunnel_imported", &[("name", &name)]))
                }
                Err(e) => toast::error(cx, e),
            }
            sync(st.tunnel.status(), cx);
        });
    })
    .detach();
}
