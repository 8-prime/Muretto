//! The Content section's other tabs: showrooms, weather, in-game apps,
//! post-processing filters and fonts.

use std::path::PathBuf;

use gpui_kit::{
    AnyElement, Context, Div, IntoElement, ObjectFit, SharedString, div, img, pattern_slash,
    prelude::*, px, rgb,
};
use muretto_core::{
    Library, Origin,
    content::road_temperature,
    extras::{self, AppKind, Extras},
    ini::Ini,
    session::format_time,
    settings::{self, GAMEPLAY, VIDEO, apps::set_active},
};

use super::{Busy, ContentScreen, Item, Row, Tab, added, join, paragraphs, strip, text};
use crate::{
    theme::{GAP, RADIUS, color, hsla},
    ui::{button, label, mono, stat_strip},
};

/// The rows of one of the other tabs.
pub(super) fn rows(extras: &Extras, tab: Tab, game: &crate::game::Game) -> Vec<Row> {
    let origin_badge = |origin: Origin| match origin {
        Origin::Kunos => "KUNOS",
        Origin::Dlc => "DLC",
        Origin::Mod => "MOD",
    };
    let row = |id: &str, title: &str, detail: String, badge: &'static str, path: &PathBuf| Row {
        haystack: format!("{title} {id} {detail} {badge}").to_lowercase(),
        id: id.to_owned(),
        title: SharedString::from(title.to_owned()),
        detail: detail.into(),
        badge,
        off: false,
        group: String::new(),
        figure: 0.,
        added: added(path),
    };
    match tab {
        Tab::Showrooms => extras
            .showrooms
            .iter()
            .map(|s| {
                row(
                    &s.id,
                    &s.name,
                    megabytes(s.size),
                    origin_badge(s.origin),
                    &s.dir,
                )
            })
            .collect(),
        Tab::Weather => {
            let session = &game.session().weather_id;
            extras
                .weather
                .iter()
                .map(|w| {
                    let badge = if &w.id == session {
                        "IN SESSION"
                    } else {
                        origin_badge(w.origin)
                    };
                    row(&w.id, &weather_name(game, w), w.id.clone(), badge, &w.dir)
                })
                .collect()
        }
        Tab::Apps => extras
            .apps
            .iter()
            .map(|app| {
                let on = app_on(game, app.kind, &app.id);
                let detail = join([
                    Some(app.kind.label().to_owned()),
                    app.version.clone(),
                    app.author.clone(),
                ]);
                Row {
                    off: !on,
                    ..row(
                        &app.id,
                        &app.name,
                        detail,
                        if on { "ON" } else { "OFF" },
                        &app.dir,
                    )
                }
            })
            .collect(),
        Tab::Filters => {
            let current = current_filter(game);
            extras
                .filters
                .iter()
                .map(|filter| {
                    let badge = if filter.id.eq_ignore_ascii_case(&current) {
                        "IN USE"
                    } else {
                        origin_badge(filter.origin)
                    };
                    let sections = filter.settings.section_names().count();
                    row(
                        &filter.id,
                        &filter.id,
                        format!("{sections} sections"),
                        badge,
                        &filter.path,
                    )
                })
                .collect()
        }
        Tab::Fonts => extras
            .fonts
            .iter()
            .map(|font| {
                row(
                    &font.id,
                    &font.id,
                    format!("{} glyphs", glyphs(&font.metrics)),
                    "",
                    &font.sheet,
                )
            })
            .collect(),
        Tab::Cars | Tab::Tracks => Vec::new(),
    }
}

/// A weather's name as the Drive page shows it.
fn weather_name(game: &crate::game::Game, weather: &extras::WeatherFolder) -> String {
    game.library
        .weather(&weather.id)
        .map_or_else(|| weather.name.clone(), |w| w.name.clone())
}

/// The filter `video.ini` names; the game falls back to `default`.
fn current_filter(game: &crate::game::Game) -> String {
    game.config
        .get(VIDEO, "POST_PROCESS", "FILTER")
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "default".to_owned())
}

/// Whether an app runs: Python apps as `python.ini` says, Lua apps
/// whenever the patch is there to run them.
fn app_on(game: &crate::game::Game, kind: AppKind, id: &str) -> bool {
    match kind {
        AppKind::Python => game
            .config
            .flag(settings::PYTHON, &id.to_uppercase(), "ACTIVE")
            .unwrap_or(false),
        AppKind::Lua => game.patch_runs(),
    }
}

impl ContentScreen {
    /// The file or folder of the item chosen on one of the other tabs.
    pub(super) fn extra_path(&self) -> Option<PathBuf> {
        let id = self.selected()?;
        let extras = &self.extras;
        match self.tab {
            Tab::Showrooms => extras
                .showrooms
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.dir.clone()),
            Tab::Weather => extras
                .weather
                .iter()
                .find(|w| w.id == id)
                .map(|w| w.dir.clone()),
            Tab::Apps => extras
                .apps
                .iter()
                .find(|a| a.id == id)
                .map(|a| a.dir.clone()),
            // The folder: a filter or font file would open in an editor or
            // image viewer.
            Tab::Filters => extras
                .filters
                .iter()
                .find(|f| f.id == id)
                .and_then(|f| f.path.parent().map(PathBuf::from)),
            Tab::Fonts => extras
                .fonts
                .iter()
                .find(|f| f.id == id)
                .and_then(|f| f.sheet.parent().map(PathBuf::from)),
            Tab::Cars | Tab::Tracks => None,
        }
    }

    /// Deletes the chosen showroom, weather, app or filter, then reads the
    /// game's content again.
    pub(super) fn remove_extra(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(extra) = self.tab.extra() else {
            return;
        };
        let install = self.game.read(cx).install.clone();
        let extras = self.extras.clone();
        self.busy = Busy::Working;
        self.error = None;
        let work = cx.background_executor().spawn(async move {
            extras::remove(&install, &extras, extra, &id).map(|()| Library::scan(&install))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                this.busy = Busy::Idle;
                match result {
                    Ok(library) => {
                        this.game
                            .update(cx, |game, cx| game.set_library(library, cx));
                    }
                    Err(error) => this.error = Some(error.to_string().into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Changes the game's settings, then lists again: the rows show which
    /// filter and apps are in use.
    fn configure(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut settings::Config) -> muretto_core::Result<()>,
    ) {
        let result = self.game.update(cx, |game, cx| {
            game.configure(cx, |config, _| change(config))
        });
        self.error = result.err().map(|error| error.to_string().into());
        self.listed = None;
        self.refresh(cx);
        cx.notify();
    }

    pub(super) fn extra_page(&self, cx: &mut Context<Self>) -> Option<Div> {
        let id = self.selected()?.to_owned();
        let page = match self.tab {
            Tab::Showrooms => self.showroom_page(&id, cx),
            Tab::Weather => self.weather_page(&id, cx),
            Tab::Apps => self.app_page(&id, cx),
            Tab::Filters => self.filter_page(&id, cx),
            Tab::Fonts => self.font_page(&id, cx),
            Tab::Cars | Tab::Tracks => None,
        }?;
        Some(page)
    }

    fn page(&self, item: Item, meta: Vec<AnyElement>, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(self.header(item, meta, cx))
            .children(self.notice())
    }

    fn showroom_page(&self, id: &str, cx: &mut Context<Self>) -> Option<Div> {
        let showroom = self.extras.showrooms.iter().find(|s| s.id == id)?.clone();
        let page = self.page(
            Item {
                title: showroom.name.clone(),
                origin: Some(showroom.origin),
                removable: showroom.origin == Origin::Mod,
                ..Item::default()
            },
            folder(&showroom.id),
            cx,
        );
        Some(
            page.child(
                stat_strip([
                    ("Scene", SharedString::from(megabytes(showroom.size))),
                    (
                        "Ambient sound",
                        if showroom.sound { "Yes" } else { "No" }.into(),
                    ),
                ])
                .max_w(px(560.)),
            )
            .child(paragraphs(
                "The scene cars stand in outside a session: in the game's own showroom, and where previews of liveries are taken.",
            )),
        )
    }

    fn weather_page(&self, id: &str, cx: &mut Context<Self>) -> Option<Div> {
        let weather = self.extras.weather.iter().find(|w| w.id == id)?.clone();
        let game = self.game.read(cx);
        let session = game.session().clone();
        let in_session = session.weather_id == weather.id;
        let coefficient = weather
            .settings
            .get("LAUNCHER", "TEMPERATURE_COEFF")
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.);
        let road = road_temperature(
            f64::from(session.ambient_c),
            session.time_seconds,
            coefficient,
        );
        let usable = game.library.weather(&weather.id).is_some();
        let weather_id = weather.id.clone();
        let use_it = (!in_session && usable).then(|| {
            button("content-use-weather", "Use in next session")
                .light()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let id = weather_id.clone();
                    this.game
                        .update(cx, |game, cx| game.edit(cx, |s| s.weather_id = id));
                    this.listed = None;
                    this.refresh(cx);
                }))
                .into_any_element()
        });
        let page = self.page(
            Item {
                title: weather_name(game, &weather),
                origin: Some(weather.origin),
                tags: if in_session {
                    vec!["In session"]
                } else {
                    Vec::new()
                },
                // The session's weather stays while it is chosen.
                removable: weather.origin == Origin::Mod && !in_session,
                actions: use_it.into_iter().collect(),
                ..Item::default()
            },
            folder(&weather.id),
            cx,
        );
        Some(
            page.child(
                stat_strip([
                    (
                        "Road heating",
                        SharedString::from(format!("{coefficient:+.2}")),
                    ),
                    (
                        "Road in the session",
                        format!(
                            "{road:.0} °C at {} and {} °C",
                            format_time(session.time_seconds),
                            session.ambient_c
                        )
                        .into(),
                    ),
                ])
                .max_w(px(560.)),
            )
            .child(ini_view(&weather.settings, &["LAUNCHER"])),
        )
    }

    fn app_page(&self, id: &str, cx: &mut Context<Self>) -> Option<Div> {
        let app = self.extras.apps.iter().find(|a| a.id == id)?.clone();
        let game = self.game.read(cx);
        let on = app_on(game, app.kind, &app.id);
        let python_off = game.config.flag(GAMEPLAY, "PYTHON", "ENABLE_PYTHON") == Some(false);
        let patch = game.patch_runs();
        let mut actions = Vec::new();
        if app.kind == AppKind::Python {
            let app_id = app.id.clone();
            actions.push(
                button(
                    "content-app-switch",
                    if on { "Turn off" } else { "Turn on" },
                )
                .light()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let app_id = app_id.clone();
                    this.configure(cx, |config| set_active(config, &app_id, !on));
                }))
                .into_any_element(),
            );
        }
        let meta = vec![text(join([
            app.version.as_deref().map(|v| {
                if v.starts_with(['v', 'V']) {
                    v.to_owned()
                } else {
                    format!("v{v}")
                }
            }),
            app.author.as_deref().map(|a| format!("by {a}")),
            Some(format!(
                "apps/{}/{}",
                match app.kind {
                    AppKind::Python => "python",
                    AppKind::Lua => "lua",
                },
                app.id
            )),
        ]))];
        let mut page = self.page(
            Item {
                title: app.name.clone(),
                tags: vec![app.kind.label(), if on { "On" } else { "Off" }],
                removable: true,
                actions,
                ..Item::default()
            },
            meta,
            cx,
        );
        page = match app.kind {
            AppKind::Python if python_off => page.child(strip(
                "Python apps are off.",
                "None of them load until they are switched on again under Settings › In-game apps.",
            )),
            AppKind::Python => page.child(strip(
                if on { "On." } else { "Off." },
                if on {
                    "It is in the game's app bar on the right of the screen."
                } else {
                    "Turn it on to find it in the game's app bar."
                },
            )),
            AppKind::Lua if !patch => page.child(strip(
                "Needs Custom Shaders Patch.",
                "Lua apps run inside the patch, which is not installed or not in use.",
            )),
            AppKind::Lua => page.child(strip(
                "Runs with Custom Shaders Patch.",
                "Find it in the patch's app list in the game.",
            )),
        };
        Some(page.when(!app.description.is_empty(), |page| {
            page.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(label("About"))
                    .child(paragraphs(&app.description)),
            )
        }))
    }

    fn filter_page(&self, id: &str, cx: &mut Context<Self>) -> Option<Div> {
        let filter = self.extras.filters.iter().find(|f| f.id == id)?.clone();
        let game = self.game.read(cx);
        let in_use = filter.id.eq_ignore_ascii_case(&current_filter(game));
        let processing = game
            .config
            .flag(VIDEO, "POST_PROCESS", "ENABLED")
            .unwrap_or(true);
        let filter_id = filter.id.clone();
        let use_it = (!in_use).then(|| {
            button("content-use-filter", "Use this filter")
                .light()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let filter_id = filter_id.clone();
                    this.configure(cx, |config| {
                        config.set(VIDEO, "POST_PROCESS", "FILTER", &filter_id)
                    });
                }))
                .into_any_element()
        });
        let mut page = self.page(
            Item {
                title: filter.id.clone(),
                origin: Some(filter.origin),
                tags: if in_use { vec!["In use"] } else { Vec::new() },
                // The filter in use stays while it is chosen.
                removable: filter.origin == Origin::Mod && !in_use,
                actions: use_it.into_iter().collect(),
                ..Item::default()
            },
            vec![text(format!("system/cfg/ppfilters/{}.ini", filter.id))],
            cx,
        );
        if !processing {
            page = page.child(strip(
                "Post-processing is off.",
                "No filter shows until it is switched on under Settings › Video.",
            ));
        }
        Some(page.child(ini_view(&filter.settings, &[])))
    }

    fn font_page(&self, id: &str, cx: &mut Context<Self>) -> Option<Div> {
        let font = self.extras.fonts.iter().find(|f| f.id == id)?.clone();
        let page = self.page(
            Item {
                title: font.id.clone(),
                ..Item::default()
            },
            vec![text(format!("content/fonts/{0}.png and {0}.txt", font.id))],
            cx,
        );
        Some(
            page.child(
                div()
                    .w_full()
                    .h(px(260.))
                    .p(px(16.))
                    .border_1()
                    .border_color(rgb(color::BORDER))
                    .rounded(RADIUS)
                    .bg(pattern_slash(hsla(color::RAISED), 10., 10.))
                    .child(
                        img(font.sheet.clone())
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    ),
            )
            .child(
                stat_strip([(
                    "Glyphs",
                    SharedString::from(glyphs(&font.metrics).to_string()),
                )])
                .max_w(px(280.)),
            )
            .child(paragraphs(
                "A bitmap font for the digital displays in cars' cockpits. Cars refer to fonts by name, so Muretto never removes one.",
            )),
        )
    }
}

/// An INI file's sections side by side, keys and values in the mono face.
fn ini_view(ini: &Ini, skip: &[&str]) -> Div {
    let sections = ini
        .sections()
        .filter(|(name, entries)| !entries.is_empty() && !skip.contains(name))
        .map(|(name, entries)| {
            div()
                .flex()
                .flex_col()
                .w(px(300.))
                .border_1()
                .border_color(rgb(color::BORDER))
                .rounded(RADIUS)
                .child(
                    div()
                        .px(px(12.))
                        .py(px(8.))
                        .border_b_1()
                        .border_color(rgb(color::BORDER))
                        .child(label(name)),
                )
                .children(entries.iter().map(|(key, value)| {
                    div()
                        .flex()
                        .justify_between()
                        .gap(px(12.))
                        .px(px(12.))
                        .py(px(4.))
                        .child(
                            mono(key.to_lowercase(), 11.5)
                                .text_color(rgb(color::TEXT_MUTED))
                                .truncate(),
                        )
                        .child(mono(value.clone(), 11.5).truncate())
                }))
        });
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(label("Settings"))
        .child(div().flex().flex_wrap().gap(GAP).children(sections))
}

fn folder(id: &str) -> Vec<AnyElement> {
    vec![
        text("folder".to_owned()),
        mono(id.to_owned(), 12.)
            .text_color(rgb(color::TEXT))
            .into_any_element(),
    ]
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1e6)
}

/// A font's metrics file has a line per glyph.
fn glyphs(metrics: &std::path::Path) -> usize {
    std::fs::read_to_string(metrics)
        .map(|text| text.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0)
}
