//! Preparing the light of tracks for the Vulkan renderer: a layout's own on
//! its page, and that of all tracks at the foot of their list.

use gpui_kit::{Context, Div, FontWeight, div, prelude::*, px, relative, rgb};
use muretto_core::{
    Track,
    track_light::{Light, Place, expected_bytes},
};

use super::ContentScreen;
use crate::{
    theme::{RADIUS, color},
    ui::{button, label, meter},
};

impl ContentScreen {
    /// How it stands with the light of the layout shown, and what can be done
    /// about it. Nothing without a renderer that can prepare it.
    pub(super) fn light_of(
        &self,
        track: &Track,
        layout: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let lighting = self.lighting.read(cx);
        if !lighting.is_offered(cx) {
            return None;
        }
        let place = Place::new(track, layout);
        let failure = lighting.failure(&place).cloned();
        let light = lighting.light(&place);
        let work = lighting.working_on(&place).map(|work| work.fraction());
        let waiting = lighting.is_waiting(&place);

        let prepare = |text: &'static str, cx: &mut Context<Self>| {
            let (track, layout) = (track.clone(), layout.map(str::to_owned));
            button("light-prepare", text).on_click(cx.listener(move |this, _, _, cx| {
                this.lighting.update(cx, |lighting, cx| {
                    lighting.prepare(&track, layout.as_deref(), cx);
                });
            }))
        };
        let (state, detail, action) = if let Some(fraction) = work {
            let state = match fraction {
                Some(fraction) => format!("Computing · {:.0} %", 100. * fraction),
                None => "Reading the track".to_owned(),
            };
            let stop = cx.listener(|this, _, _, cx| {
                this.lighting.update(cx, |lighting, cx| lighting.stop(cx));
            });
            (
                state,
                None,
                Some(button("light-stop", "Stop").on_click(stop)),
            )
        } else if waiting {
            ("Waits for its turn".to_owned(), None, None)
        } else {
            match light {
                Light::Ready(0) => (
                    "None needed".to_owned(),
                    Some("The renderer keeps no light for this layout.".to_owned()),
                    None,
                ),
                Light::Ready(bytes) => {
                    let remove = cx.listener(move |this, _, _, cx| {
                        this.lighting
                            .update(cx, |lighting, cx| lighting.remove(&place, cx));
                    });
                    (
                        format!("Ready · {}", size(bytes)),
                        None,
                        Some(button("light-remove", "Remove").on_click(remove)),
                    )
                }
                Light::Unchecked(bytes) => (
                    format!("Not checked · {}", size(bytes)),
                    Some(
                        "There is light from before. Checking computes it again if the track or the renderer has changed."
                            .to_owned(),
                    ),
                    Some(prepare("Check", cx)),
                ),
                Light::Missing => {
                    let length = track.layout(layout).length_m;
                    (
                        "Not prepared".to_owned(),
                        Some(format!(
                            "Computed once, in seconds for a short track and minutes for a long one. Takes about {}. Without it, the first drive starts with the game's own picture until the light is ready.",
                            size(expected_bytes(length))
                        )),
                        Some(prepare("Prepare", cx)),
                    )
                }
            }
        };
        let ready = matches!(light, Light::Ready(_)) && work.is_none() && !waiting;
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(label("Light for the Vulkan renderer"))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .p(px(12.))
                        .border_1()
                        .border_color(rgb(color::BORDER))
                        .rounded(RADIUS)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .min_h(px(32.))
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .when(ready, |text| text.text_color(rgb(color::GOOD)))
                                        .child(state),
                                )
                                .children(action),
                        )
                        .when_some(work, |panel, fraction| {
                            panel.child(meter(fraction.unwrap_or(0.)))
                        })
                        .children(detail.map(note))
                        .children(failure.map(|failure| {
                            div()
                                .line_height(relative(1.5))
                                .text_color(rgb(color::ACCENT_TEXT))
                                .child(failure)
                        })),
                ),
        )
    }

    /// Whether the light of a layout is there, to mark it in the list.
    pub(super) fn has_light(
        &self,
        track: &Track,
        layout: Option<&str>,
        cx: &gpui_kit::App,
    ) -> bool {
        let lighting = self.lighting.read(cx);
        let light = lighting.light(&Place::new(track, layout));
        lighting.is_offered(cx) && matches!(light, Light::Ready(1..))
    }

    /// Preparing all tracks, below the list of them.
    pub(super) fn light_of_all(&self, cx: &mut Context<Self>) -> Option<Div> {
        let lighting = self.lighting.read(cx);
        if !lighting.is_offered(cx) {
            return None;
        }
        let (ready, all) = lighting.count();
        let foot = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(10.))
            .p(px(14.))
            .border_t_1()
            .border_color(rgb(color::BORDER))
            .child(label("Light for the Vulkan renderer"));
        let row = || div().flex().items_center().gap_2();

        if let Some(work) = lighting.working() {
            let percent = match work.fraction {
                Some(fraction) => format!("{:.0} %", 100. * fraction),
                None => "…".to_owned(),
            };
            let left = match work.left {
                0 => "The last one".to_owned(),
                1 => "1 more after it".to_owned(),
                n => format!("{n} more after it"),
            };
            return Some(
                foot.child(
                    row()
                        .justify_between()
                        .child(div().truncate().child(work.name))
                        .child(div().flex_none().child(percent)),
                )
                .child(meter(work.fraction.unwrap_or(0.)))
                .child(row().justify_between().child(note(left)).child(
                    button("light-stop-all", "Stop").on_click(cx.listener(|this, _, _, cx| {
                        this.lighting.update(cx, |lighting, cx| lighting.stop(cx));
                    })),
                )),
            );
        }
        let paused = lighting.waiting();
        if paused > 0 {
            return Some(foot.child(note(format!("{paused} wait until the game has closed."))));
        }
        if self.preparing_all {
            let bytes = lighting.missing_bytes(cx);
            let question = format!(
                "Prepare {} {}? This can take a few minutes for each, and about {} in all. You can go on using Muretto, and drive in between.",
                all - ready,
                if all - ready == 1 {
                    "layout"
                } else {
                    "layouts"
                },
                size(bytes)
            );
            return Some(
                foot.child(note(question)).child(
                    row()
                        .child(button("light-all-yes", "Prepare").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.preparing_all = false;
                                this.lighting
                                    .update(cx, |lighting, cx| lighting.prepare_all(cx));
                            },
                        )))
                        .child(button("light-all-no", "Cancel").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.preparing_all = false;
                                cx.notify();
                            },
                        ))),
                ),
            );
        }
        Some(
            foot.child(
                row()
                    .justify_between()
                    .child(note(format!("{ready} of {all} layouts ready")))
                    .when(ready < all, |row| {
                        row.child(button("light-all", "Prepare all").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.preparing_all = true;
                                cx.notify();
                            },
                        )))
                    }),
            ),
        )
    }
}

fn note(text: String) -> Div {
    div()
        .text_size(px(12.))
        .line_height(relative(1.5))
        .text_color(rgb(color::TEXT_MUTED))
        .child(text)
}

fn size(bytes: u64) -> String {
    match bytes as f64 / 1e6 {
        mb if mb >= 1000. => format!("{:.1} GB", mb / 1000.),
        mb => format!("{mb:.0} MB"),
    }
}
