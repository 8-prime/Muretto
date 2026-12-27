//! The Content section: everything in the game folder, a tab per kind, in a
//! list that narrows as you type, and the one picked shown in full with what
//! can be done to it. Cars and tracks are here; the other kinds' pages are
//! in `extras`.

mod extras;
mod light;

use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

use gpui_kit::{
    AnyElement, App, Bounds, Context, Div, Entity, EventEmitter, FontWeight, Hsla, IntoElement,
    ObjectFit, PathBuilder, Pixels, Render, SharedString, Subscription, TestSupportExt as _,
    UniformListScrollHandle, Window, canvas,
    component::input::{Input, InputEvent, InputState},
    div, img, pattern_slash,
    prelude::*,
    px, relative, rgb, svg, uniform_list,
};
use muretto_core::{
    Car, Library, Origin, Track, TrackLayout,
    collection::{self, Disabled},
    content::plain_text,
    extras::{Extra, Extras},
    online::offers::Kind,
};

use crate::{
    game::Game,
    lighting::Lighting,
    theme::{GAP, PAGE, RADIUS, color, font, hsla},
    ui::{ChoiceField, badge, button, display, label, mono, muted, stat_strip},
};

/// Requests that reach beyond this screen.
pub enum ContentScreenEvent {
    /// The session now uses what was chosen here; show it on Drive.
    Drive,
}

/// The section's tabs, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Cars,
    Tracks,
    Showrooms,
    Weather,
    Apps,
    Filters,
    Fonts,
}

impl Tab {
    pub const ALL: [Tab; 7] = [
        Tab::Cars,
        Tab::Tracks,
        Tab::Showrooms,
        Tab::Weather,
        Tab::Apps,
        Tab::Filters,
        Tab::Fonts,
    ];

    fn kind(self) -> Option<Kind> {
        match self {
            Tab::Cars => Some(Kind::Car),
            Tab::Tracks => Some(Kind::Track),
            _ => None,
        }
    }

    fn extra(self) -> Option<Extra> {
        match self {
            Tab::Showrooms => Some(Extra::Showroom),
            Tab::Weather => Some(Extra::Weather),
            Tab::Apps => Some(Extra::App),
            Tab::Filters => Some(Extra::Filter),
            Tab::Fonts => Some(Extra::Font),
            Tab::Cars | Tab::Tracks => None,
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Tab::Cars => "cars",
            Tab::Tracks => "tracks",
            Tab::Showrooms => "showrooms",
            Tab::Weather => "weathers",
            Tab::Apps => "apps",
            Tab::Filters => "filters",
            Tab::Fonts => "fonts",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Tab::Cars => "Name, brand, class, year, mod…",
            Tab::Tracks => "Name, country, layout, mod…",
            Tab::Apps => "Name, author, Python, Lua…",
            _ => "Name or folder…",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    Name,
    Brand,
    Year,
    Added,
}

impl Sort {
    const ALL: [Sort; 4] = [Sort::Name, Sort::Brand, Sort::Year, Sort::Added];

    fn label(self, tab: Tab) -> Option<&'static str> {
        Some(match (self, tab) {
            (Sort::Name, _) => "Name",
            (Sort::Added, _) => "Recently added",
            (Sort::Brand, Tab::Cars) => "Brand",
            (Sort::Brand, Tab::Tracks) => "Country",
            (Sort::Year, Tab::Cars) => "Newest model",
            (Sort::Year, Tab::Tracks) => "Longest",
            _ => return None,
        })
    }
}

/// One line of the list.
struct Row {
    id: String,
    title: SharedString,
    detail: SharedString,
    badge: &'static str,
    off: bool,
    /// Lower-cased text the filter matches against.
    haystack: String,
    /// Brand for cars, country for tracks.
    group: String,
    /// Model year for cars, length for tracks.
    figure: f64,
    added: Option<SystemTime>,
}

/// What is happening to the chosen item.
enum Busy {
    Idle,
    /// Asked whether to remove it.
    Confirming,
    Working,
}

pub struct ContentScreen {
    game: Entity<Game>,
    lighting: Entity<Lighting>,
    /// Asked whether to prepare the light of all tracks.
    preparing_all: bool,
    tab: Tab,
    search: Entity<InputState>,
    sort: ChoiceField<Sort>,
    sort_by: Sort,
    disabled: Disabled,
    extras: Extras,
    rows: Vec<Row>,
    /// Indices into `rows` that pass the filter, in order.
    shown: Vec<usize>,
    /// The folder or file name chosen on each tab.
    chosen: [Option<String>; Tab::ALL.len()],
    /// The skin and layout pictured.
    skin: Option<String>,
    layout: Option<Option<String>>,
    busy: Busy,
    error: Option<SharedString>,
    /// The library revision the rows were built from.
    listed: Option<u64>,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ContentScreenEvent> for ContentScreen {}

impl ContentScreen {
    pub fn new(
        game: Entity<Game>,
        lighting: Entity<Lighting>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Name, brand, class, year, mod…"));
        let disabled = Disabled::scan(&game.read(cx).install);
        let extras = Extras::scan(&game.read(cx).install);
        let _subscriptions = vec![
            cx.subscribe_in(&search, window, |this, _, event, _, cx| {
                if let InputEvent::Change = event {
                    this.filter(cx);
                    cx.notify();
                }
            }),
            cx.observe(&game, |this, _, cx| {
                this.refresh(cx);
                cx.notify();
            }),
            cx.observe(&lighting, |_, _, cx| cx.notify()),
        ];
        let mut screen = Self {
            sort: ChoiceField::new(
                sort_options(Tab::Cars),
                &Sort::Name,
                window,
                cx,
                |this, sort, _, cx| {
                    this.sort_by = sort;
                    this.listed = None;
                    this.refresh(cx);
                    cx.notify();
                },
            ),
            game,
            lighting,
            preparing_all: false,
            tab: Tab::Cars,
            search,
            sort_by: Sort::Name,
            disabled,
            extras,
            rows: Vec::new(),
            shown: Vec::new(),
            chosen: Default::default(),
            skin: None,
            layout: None,
            busy: Busy::Idle,
            error: None,
            listed: None,
            scroll: UniformListScrollHandle::new(),
            _subscriptions,
        };
        screen.refresh(cx);
        screen
    }

    /// Shows another tab's content.
    pub fn set_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        self.busy = Busy::Idle;
        self.error = None;
        if self.sort_by.label(tab).is_none() {
            self.sort_by = Sort::Name;
        }
        self.sort
            .set_options(sort_options(tab), &self.sort_by, window, cx);
        self.search.update(cx, |search, cx| {
            search.set_value("", window, cx);
            search.set_placeholder(tab.placeholder(), window, cx);
        });
        self.listed = None;
        self.refresh(cx);
        cx.notify();
    }

    pub fn tab(&self) -> Tab {
        self.tab
    }

    /// How many there are of what a tab shows, switched off included.
    pub fn count(&self, tab: Tab, cx: &App) -> usize {
        let library = &self.game.read(cx).library;
        match tab {
            Tab::Cars => library.cars.len() + self.disabled.cars.len(),
            Tab::Tracks => library.tracks.len() + self.disabled.tracks.len(),
            _ => tab.extra().map_or(0, |extra| self.extras.count(extra)),
        }
    }

    /// Opens an item on a tab, e.g. one just installed.
    pub fn select(&mut self, tab: Tab, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.set_tab(tab, window, cx);
        self.choose(id.to_owned(), cx);
        if let Some(row) = self
            .shown
            .iter()
            .position(|&index| self.rows[index].id == id)
        {
            self.scroll
                .scroll_to_item(row, gpui_kit::ScrollStrategy::Center);
        }
    }

    /// The chosen item's folder or file name.
    pub fn selected(&self) -> Option<&str> {
        self.chosen[self.tab as usize].as_deref()
    }

    fn choose(&mut self, id: String, cx: &mut Context<Self>) {
        if self.selected() != Some(id.as_str()) {
            self.busy = Busy::Idle;
            self.error = None;
            self.skin = None;
            self.layout = None;
        }
        self.chosen[self.tab as usize] = Some(id);
        cx.notify();
    }

    /// Rebuilds the list when the library changed or the sort did.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let game = self.game.read(cx);
        let revision = game.installed_revision;
        if self.listed == Some(revision) {
            return;
        }
        if self.listed.is_some() {
            self.disabled = Disabled::scan(&game.install);
            self.extras = Extras::scan(&game.install);
        }
        self.listed = Some(revision);
        let library = game.library.clone();
        self.rows = match self.tab {
            Tab::Cars => car_rows(&library, &self.disabled),
            Tab::Tracks => track_rows(&library, &self.disabled),
            tab => extras::rows(&self.extras, tab, game),
        };
        sort_rows(&mut self.rows, self.sort_by);
        self.filter(cx);
        // Keep the choice if it is still there, otherwise take the first.
        let present = |id: &Option<String>, rows: &[Row]| {
            id.as_ref()
                .is_some_and(|id| rows.iter().any(|row| &row.id == id))
        };
        if !present(&self.chosen_id(), &self.rows) {
            let first = self.shown.first().map(|&index| self.rows[index].id.clone());
            self.chosen[self.tab as usize] = first;
        }
    }

    fn chosen_id(&self) -> Option<String> {
        self.selected().map(str::to_owned)
    }

    /// Keeps the rows containing every word typed.
    fn filter(&mut self, cx: &App) {
        let query = self.search.read(cx).value().to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        self.shown = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| words.iter().all(|word| row.haystack.contains(word)))
            .map(|(index, _)| index)
            .collect();
    }

    fn chosen_car<'a>(&'a self, library: &'a Library) -> Option<(&'a Car, bool)> {
        let id = self.chosen[Tab::Cars as usize].as_deref()?;
        library.car(id).map(|car| (car, false)).or_else(|| {
            self.disabled
                .cars
                .iter()
                .find(|c| c.id == id)
                .map(|c| (c, true))
        })
    }

    fn chosen_track<'a>(&'a self, library: &'a Library) -> Option<(&'a Track, bool)> {
        let id = self.chosen[Tab::Tracks as usize].as_deref()?;
        library.track(id).map(|track| (track, false)).or_else(|| {
            self.disabled
                .tracks
                .iter()
                .find(|t| t.id == id)
                .map(|t| (t, true))
        })
    }

    /// Makes the chosen car or track the session's and goes to Drive.
    fn drive(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.chosen_id() else { return };
        let Some(kind) = self.tab.kind() else { return };
        let layout = self.layout.clone();
        self.game.update(cx, |game, cx| match kind {
            Kind::Car => game.set_car(&id, cx),
            Kind::Track => {
                game.set_track(&id, cx);
                if let Some(layout) = layout {
                    game.edit(cx, |session| session.layout_id = layout);
                }
            }
        });
        cx.emit(ContentScreenEvent::Drive);
    }

    fn open_folder(&self, cx: &mut Context<Self>) {
        let game = self.game.read(cx);
        let library = game.library.clone();
        let dir = match self.tab {
            Tab::Cars => self.chosen_car(&library).map(|(car, _)| car.dir.clone()),
            Tab::Tracks => self
                .chosen_track(&library)
                .map(|(track, _)| track.dir.clone()),
            _ => self.extra_path(),
        };
        if let Some(dir) = dir {
            cx.open_with_system(&dir);
        }
    }

    /// Switches the chosen item off or on, or removes it, away from the
    /// window, then reads the game's content again.
    fn change(&mut self, action: Action, cx: &mut Context<Self>) {
        let Some(id) = self.chosen_id() else { return };
        let Some(kind) = self.tab.kind() else {
            self.remove_extra(id, cx);
            return;
        };
        let install = self.game.read(cx).install.clone();
        self.busy = Busy::Working;
        self.error = None;
        let work = cx.background_executor().spawn(async move {
            match action {
                Action::Disable => collection::disable(&install, kind, &id),
                Action::Enable => collection::enable(&install, kind, &id),
                Action::Remove => collection::remove(&install, kind, &id),
            }
            .map(|()| Library::scan(&install))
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

    fn list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let total = self.rows.len();
        let shown = self.shown.len();
        let noun = self.tab.noun();
        let rows = uniform_list(
            "content-rows",
            shown,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                let chosen = this.selected().map(str::to_owned);
                range
                    .map(|position| {
                        let row = &this.rows[this.shown[position]];
                        let id = row.id.clone();
                        let active = chosen.as_deref() == Some(row.id.as_str());
                        div()
                            .id(("content-row", position))
                            .relative()
                            .flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .h(px(48.))
                            .px(px(16.))
                            .border_b_1()
                            .border_color(rgb(color::BORDER))
                            .cursor_pointer()
                            .when(active, |row| row.bg(rgb(color::ACCENT_WASH)))
                            .when(!active, |row| {
                                row.hover(|style| style.bg(rgb(color::RAISED)))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.choose(id.clone(), cx);
                            }))
                            .when(active, |row| {
                                row.child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .top_0()
                                        .bottom_0()
                                        .w(px(2.))
                                        .bg(rgb(color::ACCENT)),
                                )
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(13.5))
                                            .text_color(rgb(if row.off {
                                                color::TEXT_DIM
                                            } else {
                                                color::TEXT
                                            }))
                                            .truncate()
                                            .child(row.title.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(rgb(color::TEXT_MUTED))
                                            .truncate()
                                            .child(row.detail.clone()),
                                    ),
                            )
                            .child(
                                crate::ui::tracked(row.badge, px(10.), 0.12)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(match row.badge {
                                        "MOD" => color::ACCENT_TEXT,
                                        _ => color::TEXT_DIM,
                                    })),
                            )
                            .test_support()
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1();

        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(300.))
            .h_full()
            .border_r_1()
            .border_color(rgb(color::BORDER))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .p(px(14.))
                    .border_b_1()
                    .border_color(rgb(color::BORDER))
                    .child(label("Filter"))
                    .child(
                        div()
                            .id("content-search")
                            .child(
                                Input::new(&self.search).prefix(
                                    svg()
                                        .path("icons/search.svg")
                                        .size(px(14.))
                                        .text_color(rgb(color::TEXT_DIM)),
                                ),
                            )
                            .test_support(),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(color::TEXT_MUTED))
                                    .whitespace_nowrap()
                                    .child(format!("{shown} of {total} {noun}")),
                            )
                            .child(div().w(px(150.)).child(self.sort.element())),
                    ),
            )
            .child(rows)
            .when(shown == 0, |column| {
                column.child(div().p(px(16.)).text_color(rgb(color::TEXT_MUTED)).child(
                    if total == 0 {
                        format!("No {noun} yet. Drop an archive on the window to add some.")
                    } else {
                        "Nothing matches that filter.".to_owned()
                    },
                ))
            })
            .children(
                (self.tab == Tab::Tracks)
                    .then(|| self.light_of_all(cx))
                    .flatten(),
            )
    }

    /// The name, what the item is, and what can be done to it.
    fn header(&self, item: Item, meta: Vec<AnyElement>, cx: &mut Context<Self>) -> Div {
        let Item {
            title,
            origin,
            tags,
            removable,
            switchable,
            off,
            drivable,
            last,
            actions: own,
        } = item;
        let working = matches!(self.busy, Busy::Working);
        let mut actions = div().flex().flex_none().items_center().gap(px(8.));
        match self.busy {
            Busy::Confirming => {
                actions =
                    actions
                        .child(muted("Delete it for good?"))
                        .child(
                            button("content-remove-cancel", "Keep it").on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.busy = Busy::Idle;
                                    cx.notify();
                                },
                            )),
                        )
                        .child(button("content-remove-confirm", "Remove").light().on_click(
                            cx.listener(|this, _, _, cx| this.change(Action::Remove, cx)),
                        ));
            }
            _ => {
                actions = actions
                    .when(drivable && !off, |row| {
                        row.child(
                            accent_button("content-drive", "Drive")
                                .on_click(cx.listener(|this, _, _, cx| this.drive(cx)))
                                .test_support(),
                        )
                    })
                    .children(own)
                    .child(
                        button("content-open-folder", "Open folder")
                            .on_click(cx.listener(|this, _, _, cx| this.open_folder(cx))),
                    )
                    .when(!working, |row| {
                        row.when(switchable && off, |row| {
                            row.child(button("content-enable", "Enable").on_click(
                                cx.listener(|this, _, _, cx| this.change(Action::Enable, cx)),
                            ))
                        })
                        // The last car or track that can be driven stays.
                        .when(switchable && !off && !last, |row| {
                            row.child(button("content-disable", "Disable").on_click(
                                cx.listener(|this, _, _, cx| this.change(Action::Disable, cx)),
                            ))
                        })
                        .when(removable && (off || !last), |row| {
                            row.child(button("content-remove", "Remove").on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.busy = Busy::Confirming;
                                    cx.notify();
                                },
                            )))
                        })
                    })
                    .when(working, |row| row.child(muted("Working…")));
            }
        }

        div()
            .flex()
            .items_start()
            .justify_between()
            .gap(GAP)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(display(&title, 30.).min_w_0().overflow_hidden())
                            .children(origin.map(origin_badge))
                            .children(tags.into_iter().map(badge))
                            .when(off, |row| row.child(badge("Disabled"))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(13.))
                            .text_color(rgb(color::TEXT_MUTED))
                            .children(meta),
                    ),
            )
            .child(actions)
    }

    fn notice(&self) -> Option<Div> {
        self.error.clone().map(|error| {
            div()
                .px(px(14.))
                .py(px(10.))
                .border_1()
                .border_color(rgb(color::ACCENT_ACTIVE))
                .rounded(RADIUS)
                .line_height(relative(1.5))
                .text_color(rgb(color::ACCENT_TEXT))
                .child(error)
        })
    }

    fn car_page(&self, car: &Car, off: bool, library: &Library, cx: &mut Context<Self>) -> Div {
        let session_skin = {
            let game = self.game.read(cx);
            (game.session().car_id == car.id).then(|| game.session().skin_id.clone())
        };
        let skin = self
            .skin
            .as_deref()
            .or(session_skin.as_deref())
            .and_then(|id| car.skin(id))
            .or(car.skins.first());
        let specs = &car.specs;
        let figure = |value: Option<f64>, unit: &str, digits: usize| -> SharedString {
            value.map_or("—".into(), |v| format!("{v:.digits$} {unit}").into())
        };
        let per_bhp = specs
            .weight_per_bhp
            .or_else(|| Some(specs.weight_kg? / specs.power_bhp.filter(|bhp| *bhp > 0.)?));
        let others_owned = library
            .cars
            .iter()
            .filter(|c| c.owned && c.id != car.id)
            .count();

        let meta = vec![
            text(join([
                Some(car.brand.clone()),
                car.country.clone(),
                car.year.map(|y| y.to_string()),
                Some(car.class_label()),
                car.drivetrain().map(str::to_owned),
                made_by(car.version.as_deref(), car.author.as_deref()),
                Some("folder".to_owned()),
            ])),
            mono(car.id.clone(), 12.)
                .text_color(rgb(color::TEXT))
                .into_any_element(),
        ];

        let swatches = car.skins.iter().enumerate().map(|(index, each)| {
            let id = each.id.clone();
            let shown = skin.is_some_and(|s| s.id == each.id);
            div()
                .id(("content-skin", index))
                .flex_none()
                .w(px(64.))
                .h(px(40.))
                .rounded(RADIUS)
                .overflow_hidden()
                .border_1()
                .border_color(rgb(if shown { color::TEXT } else { color::BORDER }))
                .bg(pattern_slash(hsla(color::RAISED), 6., 6.))
                .cursor_pointer()
                .when_some(
                    each.livery.clone().or_else(|| each.preview.clone()),
                    |tile, picture| {
                        tile.child(img(picture).size_full().object_fit(ObjectFit::Cover))
                    },
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.skin = Some(id.clone());
                    cx.notify();
                }))
                .test_support()
        });

        let description = car.plain_description();
        let left = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(GAP)
            .child(picture(
                skin.and_then(|s| s.preview.as_deref()),
                None,
                px(330.),
                ObjectFit::Cover,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(label(&match skin {
                        Some(skin) => format!("Skins · {} · {}", car.skins.len(), skin.label()),
                        None => "No skins".to_owned(),
                    }))
                    .child(div().flex().flex_wrap().gap(px(8.)).children(swatches)),
            )
            .when(!description.is_empty(), |column| {
                column.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(label("About"))
                        .child(paragraphs(&description)),
                )
            });

        let right = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(440.))
            .gap(GAP)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(stat_strip([
                        ("Power", figure(specs.power_bhp, "bhp", 0)),
                        ("Torque", figure(specs.torque_nm, "Nm", 0)),
                        ("Weight", figure(specs.weight_kg, "kg", 0)),
                    ]))
                    .child(
                        stat_strip([
                            ("Top speed", figure(specs.top_speed_kmh, "km/h", 0)),
                            ("0–100", figure(specs.acceleration_s, "s", 1)),
                            ("Weight / power", figure(per_bhp, "kg/bhp", 2)),
                        ])
                        .mt(px(-1.)),
                    ),
            )
            .when(
                !car.power_curve.is_empty() || !car.torque_curve.is_empty(),
                |column| column.child(curves(&car.power_curve, &car.torque_curve)),
            )
            .when(!car.tags.is_empty(), |column| column.child(tags(&car.tags)));

        let mut page = div().flex().flex_col().gap(px(20.)).child(self.header(
            Item {
                title: car.name.clone(),
                origin: Some(car.origin),
                removable: car.origin == Origin::Mod,
                switchable: true,
                off,
                drivable: car.owned,
                last: car.owned && others_owned == 0,
                ..Item::default()
            },
            meta,
            cx,
        ));
        if !car.owned {
            page = page.child(strip(
                "Not owned.",
                "This is a DLC car you have not bought. Buy it on Steam to drive it.",
            ));
        }
        if off {
            page = page.child(strip(
                "Disabled.",
                "The game does not see this car. Enable it to drive it again.",
            ));
        }
        page.children(self.notice())
            .child(div().flex().gap(px(20.)).child(left).child(right))
    }

    fn track_page(
        &self,
        track: &Track,
        off: bool,
        library: &Library,
        cx: &mut Context<Self>,
    ) -> Div {
        let session_layout = {
            let game = self.game.read(cx);
            (game.session().track_id == track.id).then(|| game.session().layout_id.clone())
        };
        let layout_id = self.layout.clone().or(session_layout).flatten();
        let layout: &TrackLayout = track.layout(layout_id.as_deref());
        let others_owned = library
            .tracks
            .iter()
            .filter(|t| t.owned && t.id != track.id)
            .count();
        let kind = layout
            .tags
            .iter()
            .map(|tag| tag.to_lowercase())
            .find(|tag| {
                [
                    "circuit",
                    "street",
                    "hillclimb",
                    "drift",
                    "drag",
                    "rally",
                    "oval",
                    "touge",
                ]
                .contains(&tag.as_str())
            })
            .map(|tag| capitalize(&tag));
        let meta = vec![
            text(join([
                layout.country.clone(),
                layout.city.clone(),
                kind,
                Some(match track.layouts.len() {
                    1 => "1 layout".to_owned(),
                    n => format!("{n} layouts"),
                }),
                Some("folder".to_owned()),
            ])),
            mono(track.id.clone(), 12.)
                .text_color(rgb(color::TEXT))
                .into_any_element(),
        ];

        // Only what can be driven gets light.
        let usable = track.owned && !off;
        let light = usable
            .then(|| self.light_of(track, layout.id.as_deref(), cx))
            .flatten();
        let layouts = track.layouts.iter().enumerate().map(|(index, each)| {
            let id = each.id.clone();
            let shown = std::ptr::eq(each, layout);
            let light = usable && self.has_light(track, each.id.as_deref(), cx);
            div()
                .id(("content-layout", index))
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .h(px(40.))
                .px(px(12.))
                .border_1()
                .border_color(rgb(if shown { color::ACCENT } else { color::BORDER }))
                .rounded(RADIUS)
                .bg(rgb(if shown { color::ACCENT_WASH } else { color::BG }))
                .cursor_pointer()
                .when(!shown, |tile| {
                    tile.hover(|style| style.bg(rgb(color::RAISED)))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.layout = Some(id.clone());
                    cx.notify();
                }))
                .child(div().flex_1().truncate().child(each.name.clone()))
                .when(light, |tile| tile.child(badge("Light")))
                .child(
                    mono(
                        each.length_m
                            .map_or(String::new(), |m| format!("{:.3} km", m / 1000.)),
                        12.,
                    )
                    .text_color(rgb(color::TEXT_MUTED)),
                )
                .test_support()
        });

        let description = plain_text(&layout.description);
        let left = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(GAP)
            .child(picture(
                layout.preview.as_deref(),
                layout.outline.as_deref(),
                px(330.),
                ObjectFit::Cover,
            ))
            .when(!description.is_empty(), |column| {
                column.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(label("About"))
                        .child(paragraphs(&description)),
                )
            });

        let right = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(440.))
            .gap(GAP)
            .child(stat_strip([
                (
                    "Length",
                    layout
                        .length_m
                        .map_or("—".into(), |m| format!("{:.3} km", m / 1000.).into()),
                ),
                (
                    "Pit boxes",
                    layout
                        .pit_boxes
                        .map_or("—".into(), |n| n.to_string().into()),
                ),
                (
                    "Direction",
                    layout
                        .direction
                        .as_deref()
                        .map_or("—".into(), |d| capitalize(d).into()),
                ),
            ]))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(label(&format!("Layouts · {}", track.layouts.len())))
                    .children(layouts),
            )
            .children(light)
            .when(!layout.tags.is_empty(), |column| {
                column.child(tags(&layout.tags))
            });

        let mut page = div().flex().flex_col().gap(px(20.)).child(self.header(
            Item {
                title: match track.layouts.len() {
                    1 => track.name.clone(),
                    _ => format!("{} · {}", track.name, layout.name),
                },
                origin: Some(track.origin),
                removable: track.origin == Origin::Mod,
                switchable: true,
                off,
                drivable: track.owned,
                last: track.owned && others_owned == 0,
                ..Item::default()
            },
            meta,
            cx,
        ));
        if !track.owned {
            page = page.child(strip(
                "Not owned.",
                "This is a DLC track you have not bought. Buy it on Steam to drive it.",
            ));
        }
        if off {
            page = page.child(strip(
                "Disabled.",
                "The game does not see this track. Enable it to drive it again.",
            ));
        }
        page.children(self.notice())
            .child(div().flex().gap(px(20.)).child(left).child(right))
    }
}

/// What the page header needs to know about the item shown.
#[derive(Default)]
struct Item {
    title: String,
    origin: Option<Origin>,
    /// More badges beside the name.
    tags: Vec<&'static str>,
    /// Mods only: the game's own content comes back with Steam.
    removable: bool,
    /// Whether it can be disabled and enabled: cars and tracks.
    switchable: bool,
    off: bool,
    drivable: bool,
    /// The last car or track that can be driven stays.
    last: bool,
    /// Buttons of its own, before Open folder.
    actions: Vec<AnyElement>,
}

#[derive(Clone, Copy)]
enum Action {
    Disable,
    Enable,
    Remove,
}

impl Render for ContentScreen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh(cx);
        let library = self.game.read(cx).library.clone();
        let page = match self.tab {
            Tab::Cars => self
                .chosen_car(&library)
                .map(|(car, off)| self.car_page(&car.clone(), off, &library, cx)),
            Tab::Tracks => self
                .chosen_track(&library)
                .map(|(track, off)| self.track_page(&track.clone(), off, &library, cx)),
            _ => self.extra_page(cx),
        };
        div()
            .id("content")
            .flex()
            .size_full()
            .child(self.list(cx))
            .child(
                div()
                    .id("content-detail")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_y_scroll()
                    .child(div().p(PAGE).pr(px(24.)).children(page)),
            )
    }
}

fn sort_options(tab: Tab) -> Vec<(Sort, SharedString)> {
    Sort::ALL
        .into_iter()
        .filter_map(|sort| Some((sort, SharedString::from(sort.label(tab)?))))
        .collect()
}

fn car_rows(library: &Library, disabled: &Disabled) -> Vec<Row> {
    let on = library.cars.iter().map(|car| (car, false));
    let off = disabled.cars.iter().map(|car| (car, true));
    on.chain(off)
        .map(|(car, off)| {
            let badge = row_badge(off, car.owned, car.origin);
            let detail = join([
                Some(car.brand.clone()),
                Some(car.class_label()),
                car.year.map(|y| y.to_string()),
            ]);
            Row {
                haystack: format!(
                    "{} {detail} {} {} {}",
                    car.name,
                    car.id,
                    badge,
                    car.tags.join(" ")
                )
                .to_lowercase(),
                id: car.id.clone(),
                title: car.name.clone().into(),
                detail: detail.into(),
                badge,
                off,
                group: car.brand.to_lowercase(),
                figure: car.year.map_or(0., f64::from),
                added: added(&car.dir),
            }
        })
        .collect()
}

fn track_rows(library: &Library, disabled: &Disabled) -> Vec<Row> {
    let on = library.tracks.iter().map(|track| (track, false));
    let off = disabled.tracks.iter().map(|track| (track, true));
    on.chain(off)
        .map(|(track, off)| {
            let badge = row_badge(off, track.owned, track.origin);
            let first = &track.layouts[0];
            let detail = join([
                first.country.clone(),
                match track.layouts.len() {
                    1 => first.length_m.map(|m| format!("{:.3} km", m / 1000.)),
                    n => Some(format!("{n} layouts")),
                },
            ]);
            let layouts: Vec<&str> = track.layouts.iter().map(|l| l.name.as_str()).collect();
            Row {
                haystack: format!(
                    "{} {detail} {} {} {} {}",
                    track.name,
                    track.id,
                    badge,
                    layouts.join(" "),
                    first.city.clone().unwrap_or_default()
                )
                .to_lowercase(),
                id: track.id.clone(),
                title: track.name.clone().into(),
                detail: detail.into(),
                badge,
                off,
                group: first.country.clone().unwrap_or_default().to_lowercase(),
                figure: track
                    .layouts
                    .iter()
                    .filter_map(|l| l.length_m)
                    .fold(0., f64::max),
                added: added(&track.dir),
            }
        })
        .collect()
}

fn row_badge(off: bool, owned: bool, origin: Origin) -> &'static str {
    if off {
        "DISABLED"
    } else if !owned {
        "NOT OWNED"
    } else {
        match origin {
            Origin::Kunos => "KUNOS",
            Origin::Dlc => "DLC",
            Origin::Mod => "MOD",
        }
    }
}

/// When the folder last changed, which for content is when it arrived.
fn added(dir: &Path) -> Option<SystemTime> {
    std::fs::metadata(dir).and_then(|m| m.modified()).ok()
}

/// Orders the rows; the name settles ties, and rows lacking the figure go
/// last. The rows come in name order.
fn sort_rows(rows: &mut [Row], sort: Sort) {
    match sort {
        Sort::Name => {}
        Sort::Brand => {
            rows.sort_by(|a, b| (a.group.is_empty(), &a.group).cmp(&(b.group.is_empty(), &b.group)))
        }
        Sort::Year => rows.sort_by(|a, b| b.figure.total_cmp(&a.figure)),
        Sort::Added => rows.sort_by_key(|row| std::cmp::Reverse(row.added)),
    }
}

/// A large picture, or a hatched space where there is none, with a track's
/// outline over its right side.
fn picture(image: Option<&Path>, outline: Option<&Path>, height: Pixels, fit: ObjectFit) -> Div {
    div()
        .relative()
        .flex_none()
        .w_full()
        .h(height)
        .overflow_hidden()
        .border_1()
        .border_color(rgb(color::BORDER))
        .rounded(RADIUS)
        .bg(pattern_slash(hsla(color::RAISED), 10., 10.))
        .when_some(image.map(Path::to_path_buf), |strip, image: PathBuf| {
            strip.child(img(image).absolute().size_full().object_fit(fit))
        })
        .when(image.is_none(), |strip| {
            strip.child(
                div()
                    .absolute()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(muted("No picture")),
            )
        })
        .when_some(outline.map(Path::to_path_buf), |strip, outline: PathBuf| {
            strip.child(
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .h_full()
                    .w(px(260.))
                    .p(px(18.))
                    .child(img(outline).size_full().object_fit(ObjectFit::Contain)),
            )
        })
}

/// The power and torque curves over engine speed, each scaled to its own
/// peak.
fn curves(power: &[(f32, f32)], torque: &[(f32, f32)]) -> Div {
    let rpm = power
        .iter()
        .chain(torque)
        .map(|(rpm, _)| *rpm)
        .fold((f32::MAX, f32::MIN), |(lo, hi), rpm| {
            (lo.min(rpm), hi.max(rpm))
        });
    let (power, torque) = (power.to_vec(), torque.to_vec());
    let key = |name: &str, line: Div| {
        div().flex().items_center().gap(px(6.)).child(line).child(
            div()
                .text_size(px(12.))
                .text_color(rgb(color::TEXT_MUTED))
                .child(name.to_owned()),
        )
    };
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .p(px(14.))
        .border_1()
        .border_color(rgb(color::BORDER))
        .rounded(RADIUS)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(label("Power and torque"))
                .child(
                    div()
                        .flex()
                        .gap(px(14.))
                        .child(key(
                            "bhp",
                            div().w(px(16.)).h(px(2.)).bg(rgb(color::ACCENT_TEXT)),
                        ))
                        .child(key(
                            "Nm",
                            div().flex().gap(px(3.)).children(
                                (0..3)
                                    .map(|_| div().w(px(4.)).h(px(2.)).bg(rgb(color::TEXT_MUTED))),
                            ),
                        )),
                ),
        )
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let (lo, hi) = rpm;
                    if hi <= lo {
                        return;
                    }
                    plot(
                        window,
                        bounds,
                        &torque,
                        (lo, hi),
                        hsla(color::TEXT_MUTED),
                        true,
                    );
                    plot(
                        window,
                        bounds,
                        &power,
                        (lo, hi),
                        hsla(color::ACCENT_TEXT),
                        false,
                    );
                },
            )
            .w_full()
            .h(px(130.)),
        )
        .when(rpm.1 > rpm.0, |chart| {
            chart.child(
                div()
                    .flex()
                    .justify_between()
                    .child(mono(format!("{:.0}", rpm.0), 11.).text_color(rgb(color::TEXT_DIM)))
                    .child(mono(format!("{:.0} rpm", rpm.1), 11.).text_color(rgb(color::TEXT_DIM))),
            )
        })
}

fn plot(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    points: &[(f32, f32)],
    (lo, hi): (f32, f32),
    color: Hsla,
    dashed: bool,
) {
    let peak = points.iter().map(|(_, y)| *y).fold(0., f32::max);
    if points.len() < 2 || peak <= 0. {
        return;
    }
    let mut builder = PathBuilder::stroke(px(2.));
    if dashed {
        builder = builder.dash_array(&[px(5.), px(4.)]);
    }
    for (index, (x, y)) in points.iter().enumerate() {
        let at = gpui_kit::point(
            bounds.origin.x + bounds.size.width * ((x - lo) / (hi - lo)),
            bounds.origin.y + bounds.size.height * (1. - 0.92 * (y / peak).max(0.)),
        );
        if index == 0 {
            builder.move_to(at);
        } else {
            builder.line_to(at);
        }
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn tags(tags: &[String]) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(label("Tags"))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(6.))
                .children(tags.iter().map(|tag| {
                    div()
                        .px(px(8.))
                        .py(px(4.))
                        .bg(rgb(color::CHIP))
                        .rounded(RADIUS)
                        .text_size(px(12.))
                        .text_color(rgb(color::TEXT))
                        .child(format!("#{}", tag.trim_start_matches('#').to_lowercase()))
                })),
        )
}

/// A bordered line of news about the item.
fn strip(headline: &str, text: &str) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(14.))
        .py(px(12.))
        .bg(rgb(color::SURFACE))
        .border_1()
        .border_color(rgb(color::BORDER))
        .rounded(RADIUS)
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(headline.to_owned()),
        )
        .child(
            div()
                .text_color(rgb(color::TEXT_MUTED))
                .child(text.to_owned()),
        )
}

fn paragraphs(text: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .max_w(px(720.))
        .text_size(px(13.))
        .line_height(relative(1.55))
        .text_color(rgb(color::TEXT_MUTED))
        .children(text.lines().map(|line| div().child(line.to_owned())))
}

/// The red action that sits first in a row of buttons.
fn accent_button(id: &'static str, text: &'static str) -> gpui_kit::Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(32.))
        .px(px(16.))
        .bg(rgb(color::ACCENT))
        .rounded(RADIUS)
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(0xFFFFFF))
        .cursor_pointer()
        .hover(|style| style.bg(rgb(color::ACCENT_HOVER)))
        .active(|style| style.bg(rgb(color::ACCENT_ACTIVE)))
        .child(text)
}

/// Where the content came from, outlined in red for mods.
fn origin_badge(origin: Origin) -> Div {
    let is_mod = origin == Origin::Mod;
    div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(20.))
        .px(px(6.))
        .border_1()
        .border_color(rgb(if is_mod {
            color::ACCENT
        } else {
            color::BORDER_STRONG
        }))
        .rounded(RADIUS)
        .child(
            crate::ui::tracked(&origin.label().to_uppercase(), px(10.), 0.12)
                .font_family(font::BODY)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(if is_mod {
                    color::ACCENT_TEXT
                } else {
                    color::TEXT_MUTED
                })),
        )
}

fn text(text: String) -> AnyElement {
    div().child(text).into_any_element()
}

/// "v1.4 by kaido_works", or whichever half is known.
fn made_by(version: Option<&str>, author: Option<&str>) -> Option<String> {
    let version = version.map(str::trim).filter(|v| !v.is_empty()).map(|v| {
        if v.starts_with(['v', 'V']) {
            v.to_owned()
        } else {
            format!("v{v}")
        }
    });
    let author = author.map(str::trim).filter(|a| !a.is_empty());
    match (version, author) {
        (Some(version), Some(author)) => Some(format!("{version} by {author}")),
        (Some(version), None) => Some(version),
        (None, Some(author)) => Some(format!("by {author}")),
        (None, None) => None,
    }
}

fn join(parts: impl IntoIterator<Item = Option<String>>) -> String {
    parts
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorship_reads_naturally() {
        assert_eq!(
            made_by(Some("1.4"), Some("kaido_works")).as_deref(),
            Some("v1.4 by kaido_works")
        );
        assert_eq!(made_by(Some("V2"), None).as_deref(), Some("V2"));
        assert_eq!(
            made_by(Some(" "), Some("Kunos")).as_deref(),
            Some("by Kunos")
        );
        assert_eq!(made_by(None, None), None);
    }
}
