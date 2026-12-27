//! Settings ▸ General: the shortcuts chip, the language (`LanguagePicker.svelte`: a panel under the
//! row, filtered as you type), the content country (a searchable popover), the play history, and
//! what happens when the app opens or closes.

use std::f32::consts::PI;

use gpui::{
    div, prelude::*, px, Anchor, AnyElement, Context, Empty, FontWeight, Radians, Transformation,
    Window,
};
use gpui_component::button::{ButtonCustomVariant, ButtonVariants as _};
use gpui_component::input::{Input, InputState};
use gpui_component::popover::Popover;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{ActiveTheme as _, Disableable as _};

use super::super::{keys, motion, widgets};
use super::countries;
use super::rows::{Row, Section};
use super::Settings;
use crate::i18n::{self, t};
use crate::theme;

/// Where a catalog starts reading as English in normal use: below it, the tile says how far along
/// it is (`PARTIAL_BELOW`).
const PARTIAL_BELOW: f32 = 0.9;

const WEBLATE: &str = "https://hosted.weblate.org/engage/limusic/";

impl Settings {
    pub(super) fn general(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<Section> {
        let language = Row::new("settings.general.language")
            .hint("settings.general.language_hint")
            .control(self.language_trigger(window, cx));
        let language =
            if self.lang_open { language.below(self.language_list(window, cx)) } else { language };
        let country = Row::new("settings.general.content_country")
            .hint("settings.general.content_country_hint")
            .control(self.country_picker(window, cx));
        let mut system = Vec::new();
        // On macOS ✕ always closes into the Dock (`ui::close_main`): nothing to choose there.
        if !cfg!(target_os = "macos") {
            system.push(
                Row::new("settings.general.close_to_tray")
                    .hint("settings.general.close_to_tray_hint")
                    .control(self.flag("close_to_tray", true, cx, |_, _, _| {})),
            );
        }
        system.push(
            Row::new("settings.general.play_on_start")
                .hint("settings.general.play_on_start_hint")
                .control(self.flag("play_on_start", false, cx, |_, _, _| {})),
        );
        // The engine reads both keys on every song (`state.rs`), so a flip needs nothing else.
        system.push(
            Row::new("settings.general.track_notifications")
                .hint("settings.general.track_notifications_hint")
                .control(self.flag("track_notifications", false, cx, |_, _, _| {})),
        );
        if self.on("track_notifications", false) {
            system.push(
                Row::new("settings.general.track_notifications_focused")
                    .hint("settings.general.track_notifications_focused_hint")
                    .control(self.flag("track_notifications_focused", false, cx, |_, _, _| {})),
            );
        }
        // The login entry is the system's: written before the switch is believed, and put back
        // when the system refuses. A build no installer put there cannot have one, and says so
        // instead of failing on the click.
        let can_autostart = crate::autostart::available();
        let autostart = self
            .flag("autostart", false, cx, |st, on, cx| {
                if let Err(e) = crate::autostart::set(on) {
                    st.db.set_setting("autostart", if on { "false" } else { "true" });
                    super::super::toast::error(
                        cx,
                        format!("{}: {e}", t("settings.general.autostart")),
                    );
                }
            })
            .disabled(!can_autostart);
        system.push(
            Row::new("settings.general.autostart")
                .hint(if can_autostart {
                    "settings.general.autostart_hint"
                } else {
                    "settings.general.autostart_unavailable"
                })
                .control(autostart),
        );
        if can_autostart && self.on("autostart", false) {
            system.push(
                Row::new("settings.general.start_minimized")
                    .hint("settings.general.start_minimized_hint")
                    .control(self.flag("start_minimized", false, cx, |_, _, _| {})),
            );
        }
        if !cfg!(target_os = "macos") {
            // Asked for, but the compositor draws no frames (GNOME): the app keeps its own.
            let refused = self.on("system_titlebar", false)
                && matches!(window.window_decorations(), gpui::Decorations::Client { .. })
                && cfg!(target_os = "linux");
            system.push(
                Row::new("settings.general.system_titlebar")
                    .hint(if refused {
                        "settings.general.system_titlebar_refused"
                    } else {
                        "settings.general.system_titlebar_hint"
                    })
                    .control(self.flag("system_titlebar", false, cx, |_, _, cx| {
                        super::super::reframe_main(cx)
                    })),
            );
        }
        vec![
            // The shortcuts list has no other way in from the chrome but its key.
            Section::bare(keys::settings_chip()),
            Section::new("settings.sections.language", vec![language, country]),
            Section::new(
                "settings.sections.activity",
                vec![Row::new("player.history")
                    .hint("settings.playback.play_history_hint")
                    .control(self.flag("enable_history", true, cx, |_, _, _| {}))],
            ),
            Section::new("settings.sections.system", system),
        ]
    }

    /// The row's button: the language it speaks now, a chevron that turns as the list opens.
    fn language_trigger(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let current = i18n::current(self.state.db.get_setting("locale").as_deref());
        let name = i18n::locales()
            .into_iter()
            .find(|(id, ..)| *id == current)
            .map_or_else(|| current.to_owned(), |(_, native, _)| native.to_owned());
        let turn = motion::follow(
            "settings-lang-turn",
            self.lang_open,
            motion::normal(cx),
            motion::moving(cx),
            true,
            window,
            cx,
        );
        let view = cx.entity().downgrade();
        motion::hovered("settings-lang", move |h, _, cx| {
            let theme = cx.theme();
            let (muted, input) = (theme.muted_foreground, theme.input);
            let el = div()
                .id("settings-lang")
                .h_9()
                .w(px(176.))
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .rounded(theme::radius_4xl())
                .border_1()
                .border_color(input)
                .bg(input.opacity(0.3 + 0.2 * h.t))
                .cursor_pointer()
                .text_sm()
                .child(widgets::icon("Globe02Icon").size_4().flex_none().text_color(muted))
                .child(div().flex_1().truncate().child(name))
                .child(
                    widgets::icon("ArrowDown01Icon")
                        .size_4()
                        .flex_none()
                        .text_color(muted)
                        .with_transformation(Transformation::rotate(Radians(PI * turn))),
                )
                .on_click(move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| {
                        this.lang_open = !this.lang_open;
                        if this.lang_open {
                            // Only one General picker open at a time.
                            this.country_open = false;
                            this.country_query.update(cx, |s, cx| s.set_value("", window, cx));
                            this.lang_query.update(cx, |s, cx| s.focus(window, cx));
                        }
                        cx.notify();
                    });
                });
            h.track(el).into_any_element()
        })
        .into_any_element()
    }

    /// Two columns of languages under a filter, then the Weblate link.
    fn language_list(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let current = i18n::current(self.state.db.get_setting("locale").as_deref());
        let q = self.lang_query.read(cx).value().trim().to_lowercase();
        let matches: Vec<_> = i18n::locales()
            .into_iter()
            .filter(|(id, native, english)| {
                q.is_empty() || [id, native, english].iter().any(|s| s.to_lowercase().contains(&q))
            })
            .collect();
        let shown = motion::arrive(
            "settings-lang-list",
            self.lang_open,
            motion::fast(cx),
            &motion::enter(cx),
            window,
            cx,
        );
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let view = cx.entity().downgrade();
        let tiles = matches.into_iter().enumerate().map(|(i, (id, native, english))| {
            let active = id == current;
            let mut sub = Vec::new();
            if english != native {
                sub.push(english.to_owned());
            }
            let done = i18n::coverage(id);
            if done < PARTIAL_BELOW {
                sub.push(format!("{}%", (done * 100.).round()));
            }
            let sub = sub.join(" · ");
            let view = view.clone();
            motion::hovered(("settings-lang-tile", i), move |h, _, cx| {
                let theme = cx.theme();
                let (primary, muted, wash) = (theme.primary, theme.muted_foreground, theme.muted);
                let el = div()
                    .id(("settings-lang-tile", i))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(theme::radius_lg())
                    .border_1()
                    .cursor_pointer()
                    .map(|d| {
                        if active {
                            d.border_color(primary.opacity(0.5)).bg(primary.opacity(0.1))
                        } else {
                            d.border_color(gpui::transparent_black()).bg(motion::mix(
                                wash.opacity(0.4),
                                wash,
                                h.t,
                            ))
                        }
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(native),
                            )
                            .child(
                                div()
                                    .h_4()
                                    .truncate()
                                    .text_size(px(11.))
                                    .line_height(px(16.))
                                    .text_color(muted)
                                    .child(sub.clone()),
                            ),
                    )
                    .when(active, |d| {
                        d.child(
                            widgets::icon("Tick02Icon").size_4().flex_none().text_color(primary),
                        )
                    })
                    .on_click(move |_, window, cx| {
                        let _ = view.update(cx, |this, cx| this.set_language(id, window, cx));
                    });
                h.track(el).into_any_element()
            })
            .into_any_element()
        });
        let tiles: Vec<AnyElement> = tiles.collect();
        let grid = if tiles.is_empty() {
            div()
                .px_1()
                .py_6()
                .text_center()
                .text_xs()
                .text_color(muted)
                .child(t("common.no_matches"))
                .into_any_element()
        } else {
            // Two columns: sixteen names down one column is the dropdown again.
            let mut cols = (Vec::new(), Vec::new());
            for (i, tile) in tiles.into_iter().enumerate() {
                if i % 2 == 0 {
                    cols.0.push(tile)
                } else {
                    cols.1.push(tile)
                }
            }
            let rows: Vec<AnyElement> = {
                let mut out = Vec::new();
                let mut right = cols.1.into_iter();
                for left in cols.0 {
                    let r = right.next();
                    out.push(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(div().flex_1().min_w_0().child(left))
                            .child(div().flex_1().min_w_0().children(r))
                            .into_any_element(),
                    );
                }
                out
            };
            div()
                .id("settings-lang-grid")
                .mt_2()
                .max_h_64()
                .overflow_y_scrollbar()
                .child(div().flex().flex_col().gap(px(6.)).pr_1().children(rows))
                .into_any_element()
        };
        let contribute = motion::hovered("settings-weblate", move |h, _, cx| {
            let theme = cx.theme();
            let (fg, muted, wash) = (theme.foreground, theme.muted_foreground, theme.muted);
            let c = motion::mix(muted, fg, h.t);
            let el = div()
                .id("settings-weblate")
                .mt_2()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .px_2()
                .py(px(6.))
                .rounded(theme::radius_lg())
                .bg(wash.opacity(h.t))
                .cursor_pointer()
                .text_size(px(11.))
                .text_color(c)
                .child(widgets::icon("TranslateIcon").size(px(14.)).flex_none().text_color(c))
                .child(div().min_w_0().child(t("settings.general.language_contribute")))
                .on_click(|_, _, cx| cx.open_url(WEBLATE));
            h.track(el).into_any_element()
        });
        div()
            .opacity(shown)
            .rounded(theme::radius_xl())
            .border_1()
            .border_color(theme.border)
            .bg(theme.background.opacity(0.6))
            .p_2()
            .child(
                Input::new(&self.lang_query)
                    .prefix(widgets::icon("Search01Icon").size_4().text_color(muted))
                    .rounded(theme::radius_lg()),
            )
            .child(grid)
            .child(contribute)
            .into_any_element()
    }

    /// The content country in force: the explicit pick, else the one derived from the UI language.
    fn content_country(&self) -> String {
        limusic_core::state::effective_content_country(
            self.state.db.get_setting("content_country").as_deref(),
            self.state.db.get_setting("locale").as_deref(),
        )
    }

    /// The content-country picker: the effective country on a trigger, then a searchable popover
    /// listing every country with the current one ticked.
    fn country_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let open = self.country_open;
        let current = self.content_country();
        let locale = i18n::current(self.state.db.get_setting("locale").as_deref());
        let label = countries::label(&current, locale);
        let turn = motion::follow(
            "settings-country-turn",
            open,
            motion::normal(cx),
            motion::moving(cx),
            true,
            window,
            cx,
        );
        let theme = cx.theme();
        let (fg, muted, input) = (theme.foreground, theme.muted_foreground, theme.input);
        let variant = ButtonCustomVariant::new(cx)
            .color(input.opacity(0.3))
            .foreground(fg)
            .hover(input.opacity(0.5))
            .active(input.opacity(0.5));
        let trigger = widgets::button("settings-country")
            .custom(variant)
            .h_9()
            .w(px(208.))
            .px_3()
            .border_1()
            .border_color(input)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(widgets::icon("Flag02Icon").size_4().flex_none().text_color(muted))
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(label))
                    .child(
                        widgets::icon("ArrowDown01Icon")
                            .size_4()
                            .flex_none()
                            .text_color(muted)
                            .with_transformation(Transformation::rotate(Radians(PI * turn))),
                    ),
            );
        let (open_view, list_view) = (cx.entity().downgrade(), cx.entity().downgrade());
        Popover::new(motion::key("settings-country", "list"))
            .anchor(Anchor::TopRight)
            .open(open)
            .on_open_change(move |open, window, cx| {
                let open = *open;
                let _ = open_view.update(cx, |this, cx| {
                    this.country_open = open;
                    if open {
                        this.lang_open = false;
                        this.country_query.update(cx, |s, cx| s.set_value("", window, cx));
                        cx.defer_in(window, |this, window, cx| {
                            this.country_query.update(cx, |s, cx| s.focus(window, cx));
                        });
                    }
                    cx.notify();
                });
            })
            .trigger(trigger)
            .w(px(264.))
            .p_2()
            .rounded(theme::radius_xl())
            .content(move |_, window, cx| {
                list_view
                    .update(cx, |this, cx| this.country_list(window, cx))
                    .unwrap_or_else(|_| Empty.into_any_element())
            })
            .into_any_element()
    }

    /// The country list under the search field: filtered by name or code, capped in height and
    /// scrolled, the country in force ticked.
    fn country_list(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let locale = i18n::current(self.state.db.get_setting("locale").as_deref());
        let current = self.content_country();
        let q = self.country_query.read(cx).value().trim().to_lowercase();
        let terms: Vec<&str> = q.split_whitespace().collect();
        let matches: Vec<(usize, &'static str, String)> = countries::COUNTRIES
            .iter()
            .enumerate()
            .filter(|(_, (code, ..))| {
                terms.is_empty() || {
                    let hay = countries::search_text(code);
                    terms.iter().all(|word| hay.contains(word))
                }
            })
            .map(|(i, (code, ..))| (i, *code, countries::label(code, locale)))
            .collect();
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let view = cx.entity().downgrade();
        let items: Vec<AnyElement> = matches
            .into_iter()
            .map(|(n, code, label)| {
                let active = code == current;
                let view = view.clone();
                motion::hovered(("settings-country-item", n), move |h, _, cx| {
                    let theme = cx.theme();
                    let (fg, wash) = (theme.foreground, theme.accent);
                    let el = div()
                        .id(("settings-country-row", n))
                        .h_8()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .rounded(theme::radius_md())
                        .bg(wash.opacity(h.t))
                        .cursor_pointer()
                        .text_sm()
                        .child(
                            widgets::icon("Tick02Icon")
                                .size_4()
                                .flex_none()
                                .text_color(fg)
                                .opacity(if active { 1. } else { 0. }),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .on_click(move |_, window, cx| {
                            let _ = view
                                .update(cx, |this, cx| this.set_content_country(code, window, cx));
                        });
                    h.track(el).into_any_element()
                })
                .into_any_element()
            })
            .collect();
        let list = if items.is_empty() {
            div()
                .px_1()
                .py_6()
                .text_center()
                .text_xs()
                .text_color(muted)
                .child(t("common.no_matches"))
                .into_any_element()
        } else {
            div()
                .id("settings-country-list")
                .mt_2()
                .max_h_64()
                .overflow_y_scrollbar()
                .child(div().flex().flex_col().gap(px(2.)).pr_1().children(items))
                .into_any_element()
        };
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(
                Input::new(&self.country_query)
                    .prefix(widgets::icon("Search01Icon").size_4().text_color(muted))
                    .rounded(theme::radius_lg()),
            )
            .child(list)
            .into_any_element()
    }

    /// Pick a catalogue country: stored for the next launches and applied to the engine's `gl` at
    /// once, then the views fetched again since the catalogue changed (classic's
    /// `refreshLanguage` after a country pick).
    fn set_content_country(
        &mut self,
        code: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(gl) = limusic_core::state::valid_content_country(code) else { return };
        self.state.db.set_setting("content_country", &gl);
        self.state.it.set_content_country(&gl);
        self.country_open = false;
        self.country_query.update(cx, |s, cx| s.set_value("", window, cx));
        (self.redraw)(cx);
        cx.notify();
    }

    /// Speak `id`: the strings, YouTube's answers (#274), and every view made again. This dialog
    /// stays open over it, its fields made again for their placeholders.
    fn set_language(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.state.db.set_setting("locale", id);
        self.state.it.set_locale(id);
        // With no explicit content country picked, the catalogue follows the UI language
        // (fr → FR), like Android's default content country. An explicit pick survives language
        // changes.
        if self
            .state
            .db
            .get_setting("content_country")
            .as_deref()
            .and_then(limusic_core::state::valid_content_country)
            .is_none()
        {
            self.state.it.set_content_country(limusic_core::state::country_for_locale(id));
        }
        i18n::init(Some(id));
        crate::tray::relabel();
        #[cfg(windows)]
        crate::taskbar::refresh();
        self.lang_open = false;
        self.country_open = false;
        self.relabel(window, cx);
        (self.redraw)(cx);
        cx.notify();
    }

    /// New fields for a new language: a placeholder is kept from when its field was made.
    fn relabel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fresh = |key: &str, value: String, window: &mut Window, cx: &mut Context<Self>| {
            let key = key.to_owned();
            cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder(t(&key));
                s.set_value(value, window, cx);
                s
            })
        };
        let q = self.query.read(cx).value().to_string();
        let p = self.proxy.read(cx).value().to_string();
        self.query = fresh("settings.search.placeholder", q, window, cx);
        self.lang_query = fresh("settings.general.language_search", String::new(), window, cx);
        self.country_query =
            fresh("settings.general.content_country_search", String::new(), window, cx);
        self.proxy = fresh("settings.general.proxy_placeholder", p, window, cx);
        let name = self.rpc_name.read(cx).value().to_string();
        self.rpc_name = fresh("settings.discord.app_name_placeholder", name, window, cx);
        self.look.relabel(window, cx);
        // Its sample line is words of the old language.
        self.lyrics_look = None;
        self.subscribe_inputs(cx);
    }
}
