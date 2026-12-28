//! Offline downloads: the titlebar's Downloads button and its panel (`DownloadsPanel.svelte`), the
//! per-song and per-collection download controls, and the reactive state every row, page and menu
//! reads. The work itself is the engine's (`limusic_core::download`): a queue that resolves M4A/
//! Opus streams, downloads in chunks with resume/pause/retry, tags files and caches their covers.
//!
//! The window's copy of the queue and of what is downloaded follows `download-progress` and
//! `downloaded-updated`, and is read through [`song_state`] / [`collection_state`].

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use gpui::{
    div, prelude::*, px, relative, Anchor, AnyElement, App, ClickEvent, Context, Entity,
    FontWeight, Global, Hsla, MouseButton, SharedString, Window,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::popover::Popover;
use gpui_component::slider::{SliderEvent, SliderState};
use gpui_component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _};
use innertube::SongItem;
use limusic_core::download::{self as core_download, DownloadStatus, DownloadTask};
use limusic_core::rt;
use limusic_core::state::AppState;
use serde_json::Value;

use super::toast;
use super::tracks::Hi;
use super::widgets;
use crate::i18n::{t, tf};
use crate::theme;

/// Whether a song is idle, being fetched, or on disk.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DownloadState {
    Idle,
    Downloading,
    Downloaded,
}

fn is_active(status: &DownloadStatus) -> bool {
    matches!(
        status,
        DownloadStatus::Queued
            | DownloadStatus::Downloading
            | DownloadStatus::Tagging
            | DownloadStatus::Paused
    )
}

/// The titlebar's small badge and open state, kept apart from the queue so a progress tick only
/// redraws the panel, not the whole window.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Badge {
    active: usize,
    open: bool,
}
impl Global for Badge {}

struct DownloadsModel(Entity<Downloads>);
impl Global for DownloadsModel {}

pub struct Downloads {
    state: Arc<AppState>,
    tasks: Vec<DownloadTask>,
    downloaded: HashSet<String>,
    covers: HashMap<String, String>,
    open: bool,
    rescanning: bool,
}

/// Start tracking downloads for the window. Call after `Ui` is set: actions read `nav::state`.
pub fn init(state: &Arc<AppState>, cx: &mut App) {
    let mut d = Downloads {
        state: state.clone(),
        tasks: Vec::new(),
        downloaded: HashSet::new(),
        covers: HashMap::new(),
        open: false,
        rescanning: false,
    };
    d.reload_all();
    let model = cx.new(|_| d);
    let active = model.read(cx).active_count();
    cx.set_global(DownloadsModel(model.clone()));
    cx.set_global(Badge { active, open: false });
}

pub fn model(cx: &App) -> Entity<Downloads> {
    cx.global::<DownloadsModel>().0.clone()
}

fn sync_badge(cx: &mut App, d: &Downloads) {
    let next = Badge { active: d.active_count(), open: d.open };
    let changed = cx.try_global::<Badge>().is_none_or(|b| *b != next);
    if changed {
        if cx.try_global::<Badge>().is_some() {
            cx.update_global::<Badge, _>(|b, _| *b = next);
        } else {
            cx.set_global(next);
        }
    }
}

impl Downloads {
    fn reload_all(&mut self) {
        self.tasks = self
            .state
            .downloads
            .get_tasks()
            .into_iter()
            .filter(|t| t.status != DownloadStatus::Cancelled)
            .collect();
        self.reload_meta();
    }

    fn reload_meta(&mut self) {
        self.downloaded = self.state.downloads.get_downloaded_ids().into_iter().collect();
        self.covers.clear();
        if let Ok(tracks) = self.state.db.get_all_downloaded_tracks() {
            for track in tracks {
                if self.downloaded.contains(&track.video_id) {
                    if let Some(thumb) = track.thumbnail {
                        self.covers.insert(track.video_id, thumb);
                    }
                }
            }
        }
    }

    fn active_count(&self) -> usize {
        self.tasks.iter().filter(|t| is_active(&t.status)).count()
    }

    fn paused(&self) -> bool {
        self.tasks.iter().any(|t| matches!(&t.status, DownloadStatus::Paused))
    }

    fn has_failed(&self) -> bool {
        self.tasks.iter().any(|t| matches!(&t.status, DownloadStatus::Failed))
    }

    fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.open = open;
        sync_badge(cx, self);
        cx.notify();
    }

    fn cancel(&mut self, id: String, cx: &mut Context<Self>) {
        self.state.downloads.cancel(&id);
        self.tasks.retain(|t| t.id != id);
        sync_badge(cx, self);
        cx.notify();
    }

    fn cancel_all(&mut self, cx: &mut Context<Self>) {
        self.state.downloads.cancel_all();
        self.tasks.retain(|t| !is_active(&t.status));
        sync_badge(cx, self);
        cx.notify();
    }

    fn pause_all(&mut self, cx: &mut Context<Self>) {
        self.state.downloads.pause_downloads();
        for t in &mut self.tasks {
            if matches!(t.status, DownloadStatus::Queued | DownloadStatus::Downloading) {
                t.status = DownloadStatus::Paused;
                t.attempt = 0;
                t.error = None;
            }
        }
        sync_badge(cx, self);
        cx.notify();
    }

    fn resume_all(&mut self, cx: &mut Context<Self>) {
        self.state.downloads.resume_downloads();
        for t in &mut self.tasks {
            if t.status == DownloadStatus::Paused {
                t.status = DownloadStatus::Queued;
                t.attempt = 0;
                t.error = None;
            }
        }
        sync_badge(cx, self);
        cx.notify();
    }

    fn clear_completed(&mut self, cx: &mut Context<Self>) {
        self.state.downloads.clear_completed();
        self.tasks.retain(|t| is_active(&t.status));
        sync_badge(cx, self);
        cx.notify();
    }

    fn retry(&mut self, id: String, cx: &mut Context<Self>) {
        if let Err(e) = self.state.downloads.retry_failed(&id) {
            toast::error(cx, e);
        }
    }

    fn retry_all_failed(&mut self, cx: &mut Context<Self>) {
        let n = self.state.downloads.retry_all_failed();
        if n > 0 {
            toast::success(cx, tf("download.retry_all_queued", &[("count", &n.to_string())]));
        } else {
            toast::info(cx, t("download.retry_all_none"));
        }
    }

    fn dismiss(&mut self, id: String, cx: &mut Context<Self>) {
        match self.state.downloads.dismiss_failed(&id) {
            Ok(()) => {
                self.tasks.retain(|t| t.id != id);
                sync_badge(cx, self);
                cx.notify();
            }
            Err(e) => toast::error(cx, e),
        }
    }

    fn rescan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.rescanning {
            return;
        }
        self.rescanning = true;
        cx.notify();
        let state = self.state.clone();
        let job = rt::spawn(async move { state.downloads.rescan_imported_files().await });
        cx.spawn_in(window, async move |this, cx| {
            let count = job.await.unwrap_or(0);
            let _ = this.update_in(cx, |this, _window, cx| {
                this.rescanning = false;
                cx.notify();
                if count > 0 {
                    toast::success(cx, tf("download.rescanned", &[("count", &count.to_string())]));
                } else {
                    toast::info(cx, t("download.rescan_none"));
                }
            });
        })
        .detach();
    }

    fn open_folder(&self, cx: &mut Context<Self>) {
        let dir = self.state.downloads.download_dir();
        let _ = std::fs::create_dir_all(&dir);
        core_download::open_folder(&dir);
        cx.notify();
    }
}

/// Delete a downloaded track: file off disk, row off the database, check back to a download button.
pub fn delete_downloaded(video_id: &str, title: &str, cx: &mut App) {
    let st = super::nav::state(cx);
    match st.downloads.delete_downloaded(video_id) {
        Ok(()) => {
            let model = model(cx);
            model.update(cx, |d, cx| {
                d.downloaded.remove(video_id);
                d.covers.remove(video_id);
                d.tasks.retain(|t| t.video_id != video_id);
                sync_badge(cx, d);
                cx.notify();
            });
            toast::success(cx, tf("download.deleted", &[("title", title)]));
            cx.refresh_windows();
        }
        Err(e) => toast::error(cx, e),
    }
}

/// Queue one song from the UI. Local files are skipped silently; the engine's own state is
/// checked first so a double click does not toast twice.
pub fn download_song(song: SongItem, cx: &mut App) {
    if limusic_core::local::is_local_song(&song.video_id) {
        return;
    }
    let st = super::nav::state(cx);
    if st.downloads.is_queued_or_downloaded(&song.video_id) {
        return;
    }
    match core_download::download_song(&st, &song, None) {
        Ok(_) => toast::info(cx, format!("{}: {}", t("download.downloading"), song.title)),
        Err(e) => toast::error(cx, e),
    }
}

/// Queue a whole playlist into a subfolder.
pub fn download_playlist(id: String, title: Option<String>, cx: &mut App) {
    toast::info(cx, t("download.downloading"));
    super::nav::try_run(cx, move |st| async move {
        let count = core_download::download_playlist(&st, id, title).await?;
        Ok(Some(format!("{count} {} {}", t("common.songs"), t("download.queued"))))
    });
}

/// Queue a whole album into a subfolder.
pub fn download_album(id: String, title: Option<String>, cx: &mut App) {
    toast::info(cx, t("download.downloading"));
    super::nav::try_run(cx, move |st| async move {
        let count = core_download::download_album(&st, id, title).await?;
        Ok(Some(format!("{count} {} {}", t("common.songs"), t("download.queued"))))
    });
}

/// Re-read what the engine has (after the launch scan, a delete-all, or a completion).
pub fn refresh(cx: &mut App) {
    let model = model(cx);
    model.update(cx, |d, cx| {
        d.reload_all();
        sync_badge(cx, d);
        cx.notify();
    });
    cx.refresh_windows();
}

/// Engine events: `download-progress` (one task changed) and `downloaded-updated` (the disk scan
/// or a delete changed what is downloaded).
pub fn on_event(name: &str, v: &Value, cx: &mut App) {
    match name {
        "download-progress" => {
            let Ok(task) = serde_json::from_value::<DownloadTask>(v.clone()) else { return };
            let model = model(cx);
            let mut completed = None;
            let mut failed = None;
            let mut structural = false;
            model.update(cx, |d, cx| {
                match &task.status {
                    DownloadStatus::Cancelled => {
                        d.tasks.retain(|t| t.id != task.id);
                        structural = true;
                    }
                    DownloadStatus::Queued | DownloadStatus::Downloading => {
                        // A retry re-enqueues under a fresh id: drop the failed card it replaces.
                        let before = d.tasks.len();
                        d.tasks.retain(|t| {
                            !(t.video_id == task.video_id
                                && t.status == DownloadStatus::Failed
                                && t.id != task.id)
                        });
                        if d.tasks.len() != before {
                            structural = true;
                        }
                        match d.tasks.iter().position(|t| t.id == task.id) {
                            Some(ix) => {
                                let prev = d.tasks[ix].status.clone();
                                if prev != task.status {
                                    structural = true;
                                }
                                d.tasks[ix] = task.clone();
                            }
                            None => {
                                d.tasks.push(task.clone());
                                structural = true;
                            }
                        }
                    }
                    DownloadStatus::Tagging | DownloadStatus::Paused => {
                        if let Some(ix) = d.tasks.iter().position(|t| t.id == task.id) {
                            if d.tasks[ix].status != task.status {
                                structural = true;
                            }
                            d.tasks[ix] = task.clone();
                        } else {
                            d.tasks.push(task.clone());
                            structural = true;
                        }
                    }
                    DownloadStatus::Completed => {
                        let prev =
                            d.tasks.iter().find(|t| t.id == task.id).map(|t| t.status.clone());
                        if prev.as_ref() != Some(&DownloadStatus::Completed) {
                            completed = Some(task.title.clone());
                            if let Some(thumb) = task.thumbnail.clone() {
                                d.covers.insert(task.video_id.clone(), thumb);
                            }
                            structural = true;
                        }
                        d.downloaded.insert(task.video_id.clone());
                        match d.tasks.iter().position(|t| t.id == task.id) {
                            Some(ix) => d.tasks[ix] = task.clone(),
                            None => d.tasks.push(task.clone()),
                        }
                    }
                    DownloadStatus::Failed => {
                        let prev =
                            d.tasks.iter().find(|t| t.id == task.id).map(|t| t.status.clone());
                        if prev.as_ref() != Some(&DownloadStatus::Failed) {
                            failed = Some(task.title.clone());
                            structural = true;
                        }
                        match d.tasks.iter().position(|t| t.id == task.id) {
                            Some(ix) => d.tasks[ix] = task.clone(),
                            None => d.tasks.push(task.clone()),
                        }
                    }
                }
                sync_badge(cx, d);
                cx.notify();
            });
            if let Some(title) = completed {
                toast::success(cx, format!("{}: {}", t("download.downloaded"), title));
            }
            if let Some(title) = failed {
                toast::error(cx, format!("{}: {}", t("download.status_failed"), title));
            }
            if structural {
                cx.refresh_windows();
            }
        }
        "downloaded-updated" => {
            let model = model(cx);
            model.update(cx, |d, cx| {
                d.reload_meta();
                sync_badge(cx, d);
                cx.notify();
            });
            cx.refresh_windows();
        }
        _ => {}
    }
}

/// Where a song stands for the row and menu controls.
pub fn song_state(song: &SongItem, cx: &App) -> DownloadState {
    if limusic_core::local::is_local_song(&song.video_id) {
        return DownloadState::Idle;
    }
    let Some(global) = cx.try_global::<DownloadsModel>() else { return DownloadState::Idle };
    let d = global.0.read(cx);
    let id = song.video_id.as_str();
    if d.tasks.iter().any(|t| t.video_id == id && is_active(&t.status)) {
        DownloadState::Downloading
    } else if d.downloaded.contains(id) {
        DownloadState::Downloaded
    } else {
        DownloadState::Idle
    }
}

/// Where a whole album or playlist stands: downloading if any of its songs is, downloaded once
/// every song is (an empty list is idle).
pub fn collection_state(ids: &[String], cx: &App) -> DownloadState {
    let Some(global) = cx.try_global::<DownloadsModel>() else { return DownloadState::Idle };
    let d = global.0.read(cx);
    let ids: Vec<&String> =
        ids.iter().filter(|id| !id.is_empty() && !limusic_core::local::is_local_song(id)).collect();
    if ids.is_empty() {
        return DownloadState::Idle;
    }
    if ids.iter().any(|id| d.tasks.iter().any(|t| t.video_id == **id && is_active(&t.status))) {
        DownloadState::Downloading
    } else if ids.iter().all(|id| d.downloaded.contains(*id)) {
        DownloadState::Downloaded
    } else {
        DownloadState::Idle
    }
}

/// The Downloads entry in a song's menu (`TrackMenu.svelte`): a button, a downloading state, or
/// a downloaded state.
pub fn track_menu_entry(
    menu: gpui_component::menu::PopupMenu,
    song: &SongItem,
    cx: &App,
) -> gpui_component::menu::PopupMenu {
    use gpui_component::menu::PopupMenuItem;
    if limusic_core::local::is_local_song(&song.video_id) {
        return menu;
    }
    match song_state(song, cx) {
        DownloadState::Downloading => menu.item(
            PopupMenuItem::new(t("download.downloading"))
                .icon(Icon::new(Hi("Loading03Icon")))
                .disabled(true),
        ),
        DownloadState::Downloaded => {
            let song = song.clone();
            menu.item(
                PopupMenuItem::new(t("download.downloaded"))
                    .icon(Icon::new(Hi("CheckmarkCircle02Icon")))
                    .disabled(true),
            )
            .item(
                PopupMenuItem::new(t("download.delete"))
                    .icon(Icon::new(Hi("Delete02Icon")))
                    .danger(true)
                    .on_click(move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        delete_downloaded(&song.video_id, &song.title, cx)
                    }),
            )
        }
        DownloadState::Idle => {
            let song = song.clone();
            menu.item(
                PopupMenuItem::new(t("download.download_track"))
                    .icon(Icon::new(Hi("Download04Icon")))
                    .on_click(move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        download_song(song.clone(), cx)
                    }),
            )
        }
    }
}

/// The download control in an album or playlist header: download, downloading, or downloaded.
/// `kind` is `"album"` or `"playlist"` for the tooltip/label keys.
pub fn collection_button(
    id: &'static str,
    kind: &'static str,
    item_id: String,
    title: Option<String>,
    video_ids: Vec<String>,
    cx: &App,
) -> AnyElement {
    let state = collection_state(&video_ids, cx);
    let theme = cx.theme();
    let label = match (kind, state) {
        ("album", DownloadState::Idle) => t("download.download_album"),
        ("playlist", DownloadState::Idle) => t("download.download_playlist"),
        (_, DownloadState::Downloading) => t("download.downloading"),
        (_, DownloadState::Downloaded) => t("download.downloaded"),
        _ => t("download.download_album"),
    };
    let glyph = match state {
        DownloadState::Idle => "Download04Icon",
        DownloadState::Downloading => "Loading03Icon",
        DownloadState::Downloaded => "CheckmarkCircle02Icon",
    };
    let color = match state {
        DownloadState::Idle => theme.muted_foreground,
        DownloadState::Downloading => theme.primary,
        DownloadState::Downloaded => theme.success,
    };
    widgets::button(id)
        .custom(widgets::ghost(color, cx))
        .border_1()
        .border_color(theme.border)
        .icon(Icon::new(Hi(glyph)))
        .with_size(px(20. / 0.75))
        .size(px(40.))
        .tooltip(label.clone())
        .disabled(state != DownloadState::Idle)
        .when(state != DownloadState::Idle, |b| b.cursor_default())
        .on_click(move |_, _, cx| {
            if state != DownloadState::Idle {
                return;
            }
            if kind == "album" {
                download_album(item_id.clone(), title.clone(), cx);
            } else {
                download_playlist(item_id.clone(), title.clone(), cx);
            }
        })
        .into_any_element()
}

/// Compact 28 px icon button for the panel's header and task cards.
fn tiny_button(
    id: impl Into<gpui::ElementId>,
    glyph: &'static str,
    label: String,
    color: Hsla,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Button {
    widgets::button(id)
        .custom(widgets::ghost(color, cx))
        .icon(Icon::new(Hi(glyph)))
        .with_size(px(18. / 0.75))
        .size(px(28.))
        .tooltip(label)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |ev, window, cx| {
            cx.stop_propagation();
            on_click(ev, window, cx)
        })
}

/// Friendly error lines for the panel's failed/retrying cards.
fn friendly_error(error: Option<&str>) -> String {
    let e = error.unwrap_or("");
    if e.contains("AllClientsFailed") {
        t("download.err_region")
    } else if e.contains("Unreachable") || e.contains("error sending request") {
        t("download.err_unreachable")
    } else if e.contains("Stream read error") || e.contains("error decoding") {
        t("download.err_transfer")
    } else if e.is_empty() {
        t("download.status_failed")
    } else {
        e.to_owned()
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes == 0 {
        return "0 B".into();
    }
    let k = 1024_f64;
    let sizes = ["B", "KB", "MB", "GB"];
    let bytes_f = bytes as f64;
    let i = ((bytes_f.ln() / k.ln()).floor() as usize).min(sizes.len() - 1);
    format!("{:.1} {}", bytes_f / k.powi(i as i32), sizes[i])
}

/// The titlebar's Downloads button and its panel hanging under it. Mirrors the Bell button.
pub fn title_button(anchor: Anchor, _window: &mut Window, cx: &mut App) -> impl IntoElement {
    let model = model(cx);
    let badge = cx.try_global::<Badge>().copied().unwrap_or_default();
    let theme = cx.theme();
    let lit = badge.open || badge.active > 0;
    let open = badge.open;
    let active = badge.active;
    let trigger = widgets::button("title-downloads")
        .custom(widgets::ghost(theme.foreground, cx))
        .h(px(35.))
        .w_8()
        .p_0()
        .tooltip(t("download.title"))
        .child(
            div()
                .relative()
                .flex_none()
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .child(widgets::icon("Download04Icon").size(px(16.)).text_color(if lit {
                    theme.primary
                } else {
                    theme.muted_foreground
                }))
                .when(active > 0, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(-3.))
                            .right(px(-4.))
                            .min_w(px(14.))
                            .h(px(14.))
                            .px(px(3.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(theme.primary)
                            .text_color(theme.primary_foreground)
                            .text_size(px(9.))
                            .font_weight(FontWeight::BOLD)
                            .child(if active > 9 { "9+".to_owned() } else { active.to_string() }),
                    )
                }),
        );
    let panel = model.clone();
    div().relative().flex_none().child(
        Popover::new("downloads-panel")
            .anchor(anchor)
            .open(open)
            .on_open_change(move |open, _, cx| {
                let view = model.clone();
                let _ = view.update(cx, |d, cx| d.set_open(*open, cx));
            })
            .trigger(trigger)
            .w(px(384.))
            .p_0()
            .rounded(theme::radius_xl())
            .content(move |_, window, _| {
                let room = (f32::from(window.viewport_size().height) - 96.).clamp(320., 640.);
                gpui::AnyView::from(panel.clone())
                    .cached(gpui::StyleRefinement::default().w_full().max_h(px(room)))
            }),
    )
}

/// The list of task cards, newest first.
fn render_panel(
    this: &Downloads,
    view: gpui::WeakEntity<Downloads>,
    window: &mut Window,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let (muted, primary) = (theme.muted_foreground, theme.primary);
    let active = this.active_count();
    let failed = this.has_failed();
    let paused = this.paused();

    let mut actions: Vec<AnyElement> = Vec::new();
    if failed {
        let v = view.clone();
        actions.push(
            tiny_button(
                "downloads-retry-all",
                "Refresh03Icon",
                t("download.retry_all"),
                muted,
                cx,
                move |_, _, cx| {
                    let _ = v.update(cx, |d, cx| d.retry_all_failed(cx));
                },
            )
            .into_any_element(),
        );
    }
    {
        let v = view.clone();
        let rescanning = this.rescanning;
        actions.push(
            tiny_button(
                "downloads-rescan",
                "Refresh03Icon",
                t("download.rescan"),
                if rescanning { primary } else { muted },
                cx,
                move |_, window, cx| {
                    let _ = v.update(cx, |d, cx| d.rescan(window, cx));
                },
            )
            .disabled(rescanning)
            .into_any_element(),
        );
    }
    {
        let v = view.clone();
        actions.push(
            tiny_button(
                "downloads-open-folder",
                "Folder01Icon",
                t("download.open_folder"),
                muted,
                cx,
                move |_, _, cx| {
                    let _ = v.update(cx, |d, cx| d.open_folder(cx));
                },
            )
            .into_any_element(),
        );
    }
    if active > 0 {
        let v = view.clone();
        let (glyph, label) = if paused {
            ("PlayIcon", t("download.resume_all"))
        } else {
            ("PauseIcon", t("download.pause_all"))
        };
        actions.push(
            tiny_button("downloads-pause", glyph, label, muted, cx, move |_, _, cx| {
                let _ = v.update(
                    cx,
                    |d, cx| {
                        if d.paused() {
                            d.resume_all(cx)
                        } else {
                            d.pause_all(cx)
                        }
                    },
                );
            })
            .into_any_element(),
        );
        let v = view.clone();
        actions.push(
            tiny_button(
                "downloads-cancel-all",
                "Cancel01Icon",
                t("download.cancel_all"),
                theme.danger,
                cx,
                move |_, _, cx| {
                    let _ = v.update(cx, |d, cx| d.cancel_all(cx));
                },
            )
            .into_any_element(),
        );
    }
    {
        let v = view.clone();
        actions.push(
            tiny_button(
                "downloads-clear",
                "Delete02Icon",
                t("download.clear_completed"),
                muted,
                cx,
                move |_, _, cx| {
                    let _ = v.update(cx, |d, cx| d.clear_completed(cx));
                },
            )
            .into_any_element(),
        );
    }
    {
        let v = view.clone();
        actions.push(
            tiny_button(
                "downloads-close",
                "Cancel01Icon",
                t("common.close"),
                muted,
                cx,
                move |_, _, cx| {
                    let _ = v.update(cx, |d, cx| d.set_open(false, cx));
                },
            )
            .into_any_element(),
        );
    }

    let head = div()
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .px_4()
        .py_3()
        .border_b_1()
        .border_color(theme.border.opacity(0.6))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .flex_1()
                .child(widgets::icon("Download04Icon").size(px(18.)).text_color(primary))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t("download.title")),
                ),
        )
        .child(div().flex().flex_none().items_center().gap_0p5().children(actions));

    let tasks: Vec<&DownloadTask> = this.tasks.iter().rev().collect();
    let body_room = (f32::from(window.viewport_size().height) - 96.).clamp(320., 640.);
    let body = if tasks.is_empty() {
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .h(px(body_room - 49.))
            .text_color(muted)
            .child(widgets::icon("Download04Icon").size(px(32.)).text_color(muted.opacity(0.4)))
            .child(div().text_sm().child(t("download.empty")))
            .into_any_element()
    } else {
        div()
            .id("downloads-list")
            .max_h(px((body_room - 49.).max(160.)))
            .overflow_y_scroll()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .children(tasks.into_iter().map(|task| render_task(task, view.clone(), cx)))
            .into_any_element()
    };

    div().w_full().max_h(px(body_room)).flex().flex_col().child(head).child(body).into_any_element()
}

fn render_task(task: &DownloadTask, view: gpui::WeakEntity<Downloads>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let song = SongItem {
        video_id: task.video_id.clone(),
        title: task.title.clone(),
        artists: task.artist.clone(),
        thumbnail: task.thumbnail.clone(),
        ..Default::default()
    };
    let mut right: Vec<AnyElement> = Vec::new();
    match &task.status {
        DownloadStatus::Completed => {
            let done = t("download.status_completed");
            right.push(
                div()
                    .id(SharedString::from(format!("download-done-{}", task.id)))
                    .flex_none()
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(done.clone()).build(window, cx)
                    })
                    .child(
                        widgets::icon("CheckmarkCircle02Icon")
                            .size(px(16.))
                            .text_color(theme.success),
                    )
                    .into_any_element(),
            );
        }
        DownloadStatus::Failed => {
            let (v, id) = (view.clone(), task.id.clone());
            right.push(
                tiny_button(
                    "download-retry",
                    "Refresh03Icon",
                    t("download.retry"),
                    muted,
                    cx,
                    move |_, _, cx| {
                        let _ = v.update(cx, |d, cx| d.retry(id.clone(), cx));
                    },
                )
                .into_any_element(),
            );
            let (v, id) = (view.clone(), task.id.clone());
            right.push(
                tiny_button(
                    "download-dismiss",
                    "Cancel01Icon",
                    t("common.close"),
                    theme.danger,
                    cx,
                    move |_, _, cx| {
                        let _ = v.update(cx, |d, cx| d.dismiss(id.clone(), cx));
                    },
                )
                .into_any_element(),
            );
        }
        DownloadStatus::Queued
        | DownloadStatus::Downloading
        | DownloadStatus::Tagging
        | DownloadStatus::Paused => {
            let (v, id) = (view.clone(), task.id.clone());
            right.push(
                tiny_button(
                    "download-cancel",
                    "Cancel01Icon",
                    t("common.cancel"),
                    theme.danger,
                    cx,
                    move |_, _, cx| {
                        let _ = v.update(cx, |d, cx| d.cancel(id.clone(), cx));
                    },
                )
                .into_any_element(),
            );
        }
        DownloadStatus::Cancelled => {}
    }

    let line = |text: String, color: Hsla, mono: bool| {
        div()
            .min_w_0()
            .truncate()
            .text_size(px(10.5))
            .when(mono, |d| d.font_family(theme.mono_font_family.clone()))
            .text_color(color)
            .child(text)
    };
    let status: AnyElement = match &task.status {
        DownloadStatus::Downloading => {
            if task.bytes_downloaded == 0 && task.total_bytes == 0 {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .py_0p5()
                    .text_xs()
                    .text_color(muted)
                    .child(widgets::icon("Loading03Icon").size(px(14.)).text_color(theme.primary))
                    .child(t("download.initializing"))
                    .into_any_element()
            } else {
                let pct = task.progress.clamp(0., 100.);
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .h(px(6.))
                            .w_full()
                            .rounded_full()
                            .bg(theme.border.opacity(0.4))
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(relative((pct / 100.).max(0.05)))
                                    .rounded_full()
                                    .bg(theme.primary),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .gap_2()
                            .child(line(format!("{}%", pct.round()), muted, true))
                            .when(task.total_bytes > 0, |d| {
                                d.child(line(
                                    format!(
                                        "{} / {}",
                                        format_bytes(task.bytes_downloaded),
                                        format_bytes(task.total_bytes)
                                    ),
                                    muted,
                                    true,
                                ))
                            }),
                    )
                    .into_any_element()
            }
        }
        DownloadStatus::Paused => {
            let pct = task.progress.clamp(0., 100.);
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .h(px(6.))
                        .w_full()
                        .rounded_full()
                        .bg(theme.border.opacity(0.4))
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(relative((pct / 100.).max(0.05)))
                                .rounded_full()
                                .bg(theme.primary.opacity(0.5)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .gap_2()
                        .child(line(t("download.status_paused"), muted, false))
                        .child(line(format!("{}%", pct.round()), muted, true)),
                )
                .into_any_element()
        }
        DownloadStatus::Tagging => div()
            .flex()
            .items_center()
            .gap_1p5()
            .text_xs()
            .text_color(theme.warning)
            .child(div().size(px(6.)).rounded_full().bg(theme.warning))
            .child(t("download.status_tagging"))
            .into_any_element(),
        DownloadStatus::Queued => {
            if task.attempt > 0 {
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .child(line(
                        tf(
                            "download.retrying",
                            &[
                                ("attempt", &task.attempt.to_string()),
                                ("max", &task.max_attempts.to_string()),
                            ],
                        ),
                        muted,
                        false,
                    ))
                    .when_some(task.error.as_deref(), |d, e| {
                        let full = friendly_error(Some(e));
                        d.child(
                            div()
                                .id(SharedString::from(format!("download-retry-error-{}", task.id)))
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(theme.danger)
                                .child(full.clone())
                                .tooltip(move |window, cx| {
                                    gpui_component::tooltip::Tooltip::new(full.clone())
                                        .build(window, cx)
                                }),
                        )
                    })
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_xs()
                    .text_color(muted)
                    .child(widgets::icon("Loading03Icon").size(px(14.)).text_color(muted))
                    .child(t("download.status_queued"))
                    .into_any_element()
            }
        }
        DownloadStatus::Failed => {
            let full = friendly_error(task.error.as_deref());
            div()
                .id(SharedString::from(format!("download-error-{}", task.id)))
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(theme.danger)
                .child(full.clone())
                .tooltip(move |window, cx| {
                    gpui_component::tooltip::Tooltip::new(full.clone()).build(window, cx)
                })
                .into_any_element()
        }
        DownloadStatus::Cancelled => div()
            .text_xs()
            .text_color(muted)
            .child(t("download.status_cancelled"))
            .into_any_element(),
        DownloadStatus::Completed => div().into_any_element(),
    };

    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .rounded(theme::radius_lg())
        .border_1()
        .border_color(theme.border.opacity(0.4))
        .bg(theme.accent.opacity(0.5))
        .p(px(10.))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2p5()
                .child(widgets::cover(&song, 40., theme::radius_md(), 96, cx))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .child(task.title.clone()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(muted)
                                .child(task.artist.clone()),
                        ),
                )
                .children(right),
        )
        .child(status)
        .into_any_element()
}

impl gpui::Render for Downloads {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        let this: &Downloads = self;
        render_panel(this, view, window, cx)
    }
}

/// The slider in Settings ▸ Downloads: 1 to 5 simultaneous downloads, saved when released.
pub(super) fn concurrency_slider(state: &Arc<AppState>, cx: &mut App) -> Entity<SliderState> {
    let current = state.downloads.get_concurrency().clamp(1, 5) as f32;
    let slider = cx.new(|_| SliderState::new().min(1.).max(5.).step(1.).default_value(current));
    let st = state.clone();
    cx.subscribe(&slider, move |_, ev: &SliderEvent, _cx| {
        if let SliderEvent::Release(v) = ev {
            st.downloads.set_concurrency(v.start().round() as usize);
        }
    })
    .detach();
    slider
}

/// Make sure the download folder exists and show it in the OS file manager.
pub(super) fn reveal_download_dir(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    core_download::open_folder(dir);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_read_in_binary_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MB");
    }
}
