//! Settings ▸ Downloads (`SettingsDialog.svelte`'s downloads tab): where downloads land, how many
//! run at once, whether linked devices mirror them, and deleting every downloaded file.

use std::path::Path;

use gpui::{div, prelude::*, px, Context, FontWeight, PathPromptOptions, Window};
use gpui_component::button::ButtonVariants as _;
use gpui_component::{ActiveTheme as _, Sizable as _};
use limusic_core::rt;

use super::super::{downloads, toast, widgets};
use super::rows::{Row, Section};
use super::Settings;
use crate::i18n::{t, tf};

impl Settings {
    pub(super) fn downloads(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Section> {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let dir = self.state.downloads.download_dir().to_string_lossy().to_string();
        let view = cx.entity().downgrade();

        let change = {
            let view = view.clone();
            widgets::button("download-folder-change")
                .outline()
                .xsmall()
                .h_5()
                .px_2()
                .flex_none()
                .label(t("download.change_folder"))
                .on_click(move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| this.change_download_dir(window, cx));
                })
        };
        let open_dir = dir.clone();
        let open = widgets::button("download-folder-open")
            .outline()
            .xsmall()
            .h_5()
            .px_2()
            .flex_none()
            .label(t("download.open_folder"))
            .on_click(move |_, _, _| downloads::reveal_download_dir(Path::new(&open_dir)));

        let concurrency = self.concurrency.read(cx).value().start().round() as usize;
        let slider = div()
            .w(px(176.))
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .child(widgets::slider("download-concurrency", &self.concurrency, false, true, cx))
            .child(
                div()
                    .w(px(24.))
                    .flex_none()
                    .text_right()
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .font_weight(FontWeight::NORMAL)
                    .text_color(muted)
                    .child(concurrency.to_string()),
            );

        let armed = self.confirm == Some("downloads-delete-all");
        let delete = {
            let view = view.clone();
            widgets::button("downloads-delete-all")
                .map(|b| if armed { b.danger() } else { b.danger().outline() })
                .xsmall()
                .h_5()
                .px_2()
                .flex_none()
                .label(if armed {
                    t("download.delete_all_confirm")
                } else {
                    t("download.delete_all")
                })
                .on_click(move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| {
                        if this.confirmed("downloads-delete-all", cx) {
                            this.delete_all_downloads(window, cx);
                        }
                    });
                })
        };

        vec![
            Section::new(
                "download.folder",
                vec![Row::new("download.folder").desc(dir).wraps().control(
                    div().flex().flex_wrap().items_center().gap_2().child(change).child(open),
                )],
            ),
            Section::new(
                "download.max_concurrent",
                vec![Row::new("download.max_concurrent")
                    .hint("download.max_concurrent_hint")
                    .tall()
                    .control(slider)],
            ),
            Section::new(
                "download.mirror_downloads",
                vec![Row::new("download.mirror_downloads")
                    .hint("download.mirror_downloads_hint")
                    .tall()
                    .control(self.flag("mirror_downloads", false, cx, |st, _, _| {
                        st.link.sync_downloads_changed();
                    }))],
            ),
            Section::new(
                "settings.sections.storage",
                vec![Row::new("download.delete_all")
                    .hint("download.delete_all_hint")
                    .wraps()
                    .control(delete)],
            ),
        ]
    }

    fn change_download_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let folder = match picked.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                _ => None,
            };
            let _ = this.update_in(cx, |this, _window, cx| {
                if let Some(folder) = folder {
                    let folder = folder.to_string_lossy().into_owned();
                    this.state.downloads.set_download_dir(&folder);
                    downloads::refresh(cx);
                    toast::success(cx, tf("download.folder_changed", &[("path", &folder)]));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn delete_all_downloads(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.clone();
        let job = rt::spawn(async move { state.downloads.delete_all_downloads().await });
        cx.spawn_in(window, async move |this, cx| {
            let _n = job.await.unwrap_or(0);
            let _ = this.update_in(cx, |_this, _window, cx| {
                downloads::refresh(cx);
                toast::success(cx, t("download.delete_all_success"));
            });
        })
        .detach();
    }
}
