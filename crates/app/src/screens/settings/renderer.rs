//! Settings › Vulkan renderer: which renderer the game draws with, and
//! getting the Vulkan one.

use std::sync::Arc;

use gpui_kit::{
    Context, Div, Entity, EventEmitter, FontWeight, IntoElement, PathPromptOptions, Render,
    SharedString, TestSupportExt as _, Window, div, prelude::*, px, relative, rgb,
};
use muretto_core::{
    Error, Install,
    packages::{
        Progress,
        vk_renderer::{self, Installed, Release, Source},
    },
};

use super::weather::tag;
use crate::{
    game::Game,
    job::Job,
    theme::{GAP, PAGE, RADIUS, color, font},
    ui::{button, choice_tile, display, mono, muted, panel, tracked},
};

/// The page of Custom Shaders Patch is wanted.
pub struct ShowPatch;

enum Offer {
    Loading,
    Listed(Vec<Release>),
    Unavailable(SharedString),
}

pub struct RendererPage {
    game: Entity<Game>,
    source: Arc<dyn Source>,
    offer: Offer,
    job: Option<Job>,
    error: Option<SharedString>,
    confirming_removal: bool,
}

impl EventEmitter<ShowPatch> for RendererPage {}

/// Builds listed; older ones are of no use to anyone.
const VERSIONS_SHOWN: usize = 8;

impl RendererPage {
    pub fn new(game: Entity<Game>, source: Arc<dyn Source>, cx: &mut Context<Self>) -> Self {
        cx.observe(&game, |_, _, cx| cx.notify()).detach();
        let mut page = Self {
            game,
            source,
            offer: Offer::Loading,
            job: None,
            error: None,
            confirming_removal: false,
        };
        page.read_releases(cx);
        page
    }

    fn read_releases(&mut self, cx: &mut Context<Self>) {
        self.offer = Offer::Loading;
        let source = self.source.clone();
        let listing = cx
            .background_executor()
            .spawn(async move { source.releases() });
        cx.spawn(async move |this, cx| {
            let offer = match listing.await {
                Ok(releases) => Offer::Listed(releases),
                Err(error) => Offer::Unavailable(error.to_string().into()),
            };
            this.update(cx, |this, cx| {
                this.offer = offer;
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn latest(&self) -> Option<&Release> {
        match &self.offer {
            Offer::Listed(releases) => releases.first(),
            _ => None,
        }
    }

    /// Where the renderer stands, in a word, and the colour to say it in.
    pub fn standing(&self, cx: &gpui_kit::App) -> (&'static str, u32) {
        let game = self.game.read(cx);
        let Some(renderer) = &game.renderer else {
            return ("Not installed", color::TEXT_MUTED);
        };
        if renderer.chosen && renderer.needs_patch && game.patch.is_none() {
            return ("Needs the patch", color::WARN);
        }
        if self
            .latest()
            .is_some_and(|latest| latest.version != renderer.version)
        {
            return ("Update", color::ACCENT_TEXT);
        }
        match renderer.chosen {
            true => ("In use", color::GOOD),
            false => ("Off", color::TEXT_MUTED),
        }
    }

    fn run(
        &mut self,
        title: impl Into<SharedString>,
        work: impl FnOnce(&Install, &Progress) -> muretto_core::Result<Installed> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.job.is_some() {
            return;
        }
        self.error = None;
        self.confirming_removal = false;
        let install = self.game.read(cx).install.clone();
        self.job = Some(Job::start(title, install, cx, work, |this, result, cx| {
            this.job = None;
            match result {
                Ok(_) | Err(Error::Cancelled) => {}
                Err(error) => this.error = Some(error.to_string().into()),
            }
            this.game.update(cx, |game, cx| game.refresh_installed(cx));
        }));
        cx.notify();
    }

    fn install(&mut self, release: Release, cx: &mut Context<Self>) {
        let source = self.source.clone();
        self.run(
            format!("Installing {}", release.version),
            move |install, progress| {
                vk_renderer::install(install, source.as_ref(), &release, progress)
            },
            cx,
        );
    }

    fn install_from_file(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Install".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(archive) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| {
                    this.run(
                        "Installing the Vulkan renderer",
                        move |install, progress| {
                            vk_renderer::install_from_file(install, &archive, progress)
                        },
                        cx,
                    );
                })
                .ok();
            }
        })
        .detach();
    }

    /// Changes something in the game folder that takes no time.
    fn change(
        &mut self,
        change: impl FnOnce(&Install) -> muretto_core::Result<()>,
        cx: &mut Context<Self>,
    ) {
        self.confirming_removal = false;
        let install = self.game.read(cx).install.clone();
        self.error = change(&install).err().map(|e| e.to_string().into());
        self.game.update(cx, |game, cx| game.refresh_installed(cx));
        cx.notify();
    }

    fn actions(&self, renderer: Option<&Installed>, cx: &mut Context<Self>) -> Div {
        let row = div().flex().flex_none().items_center().gap(px(8.));
        if self.job.is_some() {
            return row;
        }
        if self.confirming_removal {
            return row
                .child(muted("Remove the renderer from the game folder?"))
                .child(
                    button("renderer-keep", "Keep").on_click(cx.listener(|this, _, _, cx| {
                        this.confirming_removal = false;
                        cx.notify();
                    })),
                )
                .child(
                    button("renderer-remove-confirm", "Remove")
                        .light()
                        .on_click(
                            cx.listener(|this, _, _, cx| this.change(vk_renderer::remove, cx)),
                        ),
                );
        }
        let latest = self
            .latest()
            .filter(|latest| renderer.is_none_or(|r| r.version != latest.version))
            .cloned();
        row.child(
            button("renderer-from-file", "Install from file…")
                .on_click(cx.listener(|this, _, _, cx| this.install_from_file(cx))),
        )
        .when(renderer.is_some(), |row| {
            row.child(button("renderer-remove", "Remove").on_click(cx.listener(
                |this, _, _, cx| {
                    this.confirming_removal = true;
                    cx.notify();
                },
            )))
        })
        .when_some(latest, |row, release| {
            let verb = match renderer {
                Some(_) => "Update to",
                None => "Install",
            };
            row.child(
                button("renderer-install", format!("{verb} {}", release.version))
                    .light()
                    .on_click(cx.listener(move |this, _, _, cx| this.install(release.clone(), cx))),
            )
        })
    }

    fn banner(&self, cx: &mut Context<Self>) -> Option<Div> {
        let strip = |tone| {
            div()
                .flex()
                .items_center()
                .gap(GAP)
                .min_h(px(52.))
                .px(px(16.))
                .py(px(10.))
                .bg(rgb(color::SURFACE))
                .border_1()
                .border_color(rgb(tone))
                .rounded(RADIUS)
        };
        let word = |text: &str, tone| {
            tracked(text, px(10.), 0.12)
                .flex_none()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(tone))
        };
        if let Some(job) = &self.job {
            return Some(strip(color::BORDER).child(job.strip().flex_1()));
        }
        if let Some(error) = &self.error {
            return Some(
                strip(color::ACCENT_ACTIVE)
                    .child(word("FAILED", color::ACCENT_TEXT))
                    .child(div().flex_1().min_w_0().child(error.clone()))
                    .child(button("renderer-dismiss", "Dismiss").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.error = None;
                            cx.notify();
                        },
                    ))),
            );
        }
        let game = self.game.read(cx);
        if game.patch.is_none() && game.renderer.as_ref().is_some_and(|r| r.needs_patch) {
            return Some(
                strip(color::BORDER)
                    .child(word("NEEDS THE PATCH", color::WARN))
                    .child(div().flex_1().min_w_0().child(
                        "This build learns from Custom Shaders Patch where the cars and the camera are. Without the patch the game keeps its own picture.",
                    ))
                    .child(
                        button("renderer-needs-patch", "Go to the patch")
                            .light()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ShowPatch))),
                    ),
            );
        }
        None
    }

    /// The choice itself: whose picture the game shows.
    fn choice(&self, renderer: Option<&Installed>, cx: &mut Context<Self>) -> impl IntoElement {
        let vulkan = renderer.is_some_and(|renderer| renderer.chosen);
        let patch = self.game.read(cx).patch.is_some();
        let usable = self.job.is_none() && renderer.is_some_and(|r| patch || !r.needs_patch);
        let own = if patch {
            "Assetto Corsa with CSP"
        } else {
            "Assetto Corsa"
        };
        let explained = match (renderer, vulkan) {
            (None, _) => "Install the Vulkan renderer to choose it.",
            (Some(renderer), true) if renderer.needs_patch => {
                "The Vulkan renderer draws cars, track and sky from the next start on. This build still needs Custom Shaders Patch running to tell it where they are."
            }
            (_, true) => {
                "The Vulkan renderer draws cars, track and sky from the next start on. Custom Shaders Patch stays installed but does not run, nor does what builds on it."
            }
            (_, false) => "The game draws its own picture.",
        };
        panel("The game draws with").child(
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .p(px(16.))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            choice_tile("renderer-game", own, !vulkan)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.change(vk_renderer::unchoose, cx)
                                }))
                                .test_support(),
                        )
                        .child(
                            choice_tile("renderer-vulkan", "Vulkan renderer", vulkan)
                                .when(!usable && !vulkan, |tile| {
                                    tile.opacity(0.45).cursor_default()
                                })
                                .when(usable, |tile| {
                                    tile.on_click(cx.listener(|this, _, _, cx| {
                                        this.change(vk_renderer::choose, cx)
                                    }))
                                })
                                .test_support(),
                        ),
                )
                .child(muted(explained))
                .when(vulkan && !renderer.is_some_and(|r| r.online), |choice| {
                    choice.child(muted(
                        "On a server the game still draws its own picture, because this build does not see the other drivers there.",
                    ))
                }),
        )
    }

    fn versions(&self, renderer: Option<&Installed>, cx: &mut Context<Self>) -> impl IntoElement {
        let idle = self.job.is_none();
        let line = |text: SharedString| {
            div()
                .p(px(16.))
                .text_size(px(13.))
                .line_height(relative(1.5))
                .text_color(rgb(color::TEXT_MUTED))
                .child(text)
        };
        let list = panel("Versions").flex_1();
        let releases = match &self.offer {
            Offer::Loading => return list.child(line("Reading the releases…".into())),
            Offer::Unavailable(reason) => {
                return list.child(line(reason.clone())).child(
                    div().flex().px(px(16.)).pb(px(16.)).child(
                        button("renderer-retry", "Try again")
                            .on_click(cx.listener(|this, _, _, cx| this.read_releases(cx))),
                    ),
                );
            }
            Offer::Listed(releases) if releases.is_empty() => {
                return list.child(line(
                    "None of the renderer's releases has a build for the game folder yet.".into(),
                ));
            }
            Offer::Listed(releases) => releases,
        };
        let rows = releases
            .iter()
            .take(VERSIONS_SHOWN)
            .enumerate()
            .map(|(index, release)| {
                let current = renderer.is_some_and(|r| r.version == release.version);
                let to_install = release.clone();
                div()
                    .flex()
                    .items_center()
                    .gap(GAP)
                    .h(px(46.))
                    .px(px(16.))
                    .when(index > 0, |row| {
                        row.border_t_1().border_color(rgb(color::BORDER))
                    })
                    .when(current, |row| row.bg(rgb(color::ACCENT_WASH)))
                    .child(mono(release.version.clone(), 14.).w(px(140.)))
                    .child(
                        mono(release.published.clone(), 12.5)
                            .w(px(100.))
                            .text_color(rgb(color::TEXT_MUTED)),
                    )
                    .child(
                        mono(
                            release.size_bytes.map_or(String::new(), |bytes| {
                                format!("{:.1} MB", bytes as f64 / 1e6)
                            }),
                            12.5,
                        )
                        .text_color(rgb(color::TEXT_MUTED)),
                    )
                    .child(div().flex_1())
                    .when(current, |row| {
                        row.child(
                            tracked("INSTALLED", px(10.), 0.12).font_weight(FontWeight::SEMIBOLD),
                        )
                    })
                    .when(!current && idle, |row| {
                        row.child(button(("renderer-version", index), "Install").on_click(
                            cx.listener(move |this, _, _, cx| this.install(to_install.clone(), cx)),
                        ))
                    })
            });
        list.children(rows)
    }

    fn notes(&self) -> impl IntoElement {
        let note = |title: &str, text: &'static str| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    tracked(&title.to_uppercase(), px(11.), 0.1)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(color::TEXT_MUTED)),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(relative(1.5))
                        .child(text),
                )
        };
        panel("Good to know").w(px(420.)).flex_none().child(
            div()
                .flex()
                .flex_col()
                .gap(px(18.))
                .p(px(16.))
                .child(note(
                    "Early versions",
                    "The renderer is being worked on, and parts of the game's picture are still missing from it.",
                ))
                .child(note(
                    "A track's first time",
                    "The renderer works out a track's light when it first sees it, which takes a while. It is kept for next time.",
                ))
                .child(note(
                    "If the game's own picture stays",
                    "The renderer could not draw the session. Its log, acvk-hook.log, says why. It is in Assetto Corsa's logs folder in your Documents.",
                )),
        )
    }
}

impl Render for RendererPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let renderer = self.game.read(cx).renderer.clone();
        let (standing, tone) = self.standing(cx);
        div()
            .id("renderer-page")
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(GAP)
                    .p(PAGE)
                    .font_family(font::BODY)
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap(GAP)
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(12.))
                                            .child(display("Vulkan renderer", 27.))
                                            .child(tag(standing, tone)),
                                    )
                                    .child(muted(match &renderer {
                                        Some(renderer) => format!(
                                            "Draws the game's 3D scene in place of its own renderer. Installed: {}.",
                                            renderer.version
                                        ),
                                        None => "Draws the game's 3D scene in place of its own renderer."
                                            .to_owned(),
                                    })),
                            )
                            .child(self.actions(renderer.as_ref(), cx)),
                    )
                    .children(self.banner(cx))
                    .child(self.choice(renderer.as_ref(), cx))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(GAP)
                            .child(self.versions(renderer.as_ref(), cx))
                            .child(self.notes()),
                    ),
            )
    }
}
