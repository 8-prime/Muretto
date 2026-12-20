//! Binding a wheel by using it: a dialog that asks for one control after
//! the other, finds what the player turned or pressed, measures how far it
//! goes, and lets them try it all out before anything is saved.

use std::time::{Duration, Instant};

use gpui_kit::{
    AnyElement, Context, Div, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement,
    KeyDownEvent, MouseButton, Render, SharedString, Task, TestSupportExt as _, Window, div,
    prelude::*, px, relative, rgb,
};
use muretto_core::{
    ini::Ini,
    input::{self, Event, Live},
    settings::{
        CONTROLS,
        binding::{self, Capture, Control},
        controls::{self, ACTIONS, Axis, InputMethod},
    },
};

use crate::{
    game::Game,
    theme::{GAP, RADIUS, alpha, color},
    ui::{button, display, label, mono, muted},
};

pub enum WheelEvent {
    Closed,
}

/// How often the wheel is looked at: about once for every frame.
const LOOK_EVERY: Duration = Duration::from_millis(16);

/// What the guided setup asks for, in this order.
fn guided_steps() -> Vec<Control> {
    let [up, down, ..] = ACTIONS else {
        unreachable!("the game has gears to shift");
    };
    vec![
        Control::Axis(Axis::Steering),
        Control::Axis(Axis::Throttle),
        Control::Axis(Axis::Brake),
        Control::Axis(Axis::Clutch),
        Control::Button(up),
        Control::Button(down),
    ]
}

#[derive(Clone, Copy, PartialEq)]
enum Done {
    Not,
    /// Found by using it.
    Bound,
    /// Left as it was.
    Kept,
}

pub struct WheelDialog {
    game: Entity<Game>,
    live: Live,
    /// The devices have been listed at least once.
    listed: bool,
    /// The controls as they will be saved.
    draft: Ini,
    steps: Vec<(Control, Done)>,
    /// The step being done; past the last one, everything can be tried out.
    step: usize,
    capture: Capture,
    error: Option<SharedString>,
    focus: FocusHandle,
    /// Reads the wheel for as long as the dialog is open.
    _reading: Task<()>,
}

impl EventEmitter<WheelEvent> for WheelDialog {}

impl WheelDialog {
    /// Binds `only`, or takes the player through everything a wheel needs.
    pub fn new(
        game: Entity<Game>,
        only: Option<Control>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let steps = only.map_or_else(guided_steps, |control| vec![control]);
        let state = game.read(cx);
        let mut draft = state.config.file(CONTROLS).clone();
        draft.set("HEADER", "INPUT_METHOD", InputMethod::Wheel.value());
        let (source, install) = (state.input.clone(), state.install.clone());
        let reading = cx.spawn(async move |this, cx| {
            let monitor = cx
                .background_executor()
                .spawn(async move { source.watch(&install) })
                .await;
            let monitor = match monitor {
                Ok(monitor) => monitor,
                Err(error) => {
                    let _ = this.update(cx, |this, cx| this.fail(&error, cx));
                    return;
                }
            };
            loop {
                let Ok(reading) = this.update(cx, |this, cx| this.look(&monitor, cx)) else {
                    return;
                };
                if !reading {
                    return;
                }
                cx.background_executor().timer(LOOK_EVERY).await;
            }
        });
        Self {
            game,
            live: Live::default(),
            listed: false,
            draft,
            capture: Capture::new(steps[0], Vec::new()),
            steps: steps.into_iter().map(|step| (step, Done::Not)).collect(),
            step: 0,
            error: None,
            focus,
            _reading: reading,
        }
    }

    fn guided(&self) -> bool {
        self.steps.len() > 1
    }

    fn fail(&mut self, error: &muretto_core::Error, cx: &mut Context<Self>) {
        self.error = Some(error.to_string().into());
        cx.notify();
    }

    /// Takes in what happened since the last look. Returns whether there is
    /// any point in looking again.
    fn look(&mut self, monitor: &input::Monitor, cx: &mut Context<Self>) -> bool {
        let mut found = None;
        loop {
            match monitor.next() {
                Ok(Some(event)) => {
                    let devices = matches!(event, Event::Devices(_));
                    self.live.apply(event);
                    if devices {
                        self.listed = true;
                        // Their places changed, and what was seen with them.
                        if !self.live.devices().is_empty() {
                            binding::reconcile(&mut self.draft, self.live.devices());
                        }
                        self.watch_step();
                    }
                    found = found.or_else(|| self.capture.update(&self.live, Instant::now()));
                    cx.notify();
                }
                Ok(None) => break,
                Err(error) => {
                    self.fail(&error, cx);
                    return false;
                }
            }
        }
        // A pedal is done once it has been still for a while, and then
        // there is nothing to hear from it.
        found = found.or_else(|| self.capture.update(&self.live, Instant::now()));
        let Some(bound) = found else { return true };
        let Some(&mut (control, ref mut done)) = self.steps.get_mut(self.step) else {
            return true;
        };
        *done = Done::Bound;
        binding::bind(&mut self.draft, control, bound, self.live.devices());
        self.next(cx);
        // A button has nothing to measure or try out.
        if !self.guided() && matches!(control, Control::Button(_)) {
            self.save(cx);
        }
        true
    }

    /// Starts watching for the current step.
    fn watch_step(&mut self) {
        let Some(&(control, _)) = self.steps.get(self.step) else {
            return;
        };
        let settled: Vec<Axis> = self
            .steps
            .iter()
            .filter_map(|&(step, done)| match step {
                Control::Axis(axis) if step != control && done != Done::Not => Some(axis),
                _ => None,
            })
            .collect();
        self.capture = Capture::new(control, binding::taken(&self.draft, &settled));
    }

    /// Goes on with the first step still open.
    fn next(&mut self, cx: &mut Context<Self>) {
        let open = self.steps.iter().position(|(_, done)| *done == Done::Not);
        self.step = open.unwrap_or(self.steps.len());
        self.watch_step();
        cx.notify();
    }

    fn keep(&mut self, cx: &mut Context<Self>) {
        if let Some((_, done)) = self.steps.get_mut(self.step) {
            *done = Done::Kept;
        }
        self.next(cx);
    }

    fn redo(&mut self, step: usize, cx: &mut Context<Self>) {
        self.steps[step].1 = Done::Not;
        self.step = step;
        self.watch_step();
        cx.notify();
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        if let Some(&(control, _)) = self.steps.get(self.step) {
            binding::unbind(&mut self.draft, control);
            if self.guided() {
                self.keep(cx);
            } else {
                self.save(cx);
            }
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let draft = self.draft.clone();
        let saved = self.game.update(cx, |game, cx| {
            game.configure(cx, |config, _| config.replace(CONTROLS, draft))
        });
        match saved {
            Ok(()) => cx.emit(WheelEvent::Closed),
            Err(error) => self.fail(&error, cx),
        }
    }

    fn is_bound(&self, control: Control) -> bool {
        match control {
            Control::Axis(axis) => controls::axis(&self.draft, axis).bound_to.is_some(),
            Control::Button(action) => {
                controls::binding(&self.draft, action, InputMethod::Wheel).is_some()
            }
        }
    }

    /// The steps down the left, each a way back to it.
    fn checklist(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(190.))
            .py(px(8.))
            .border_r_1()
            .border_color(rgb(color::BORDER))
            .children(
                self.steps
                    .iter()
                    .enumerate()
                    .map(|(index, &(control, done))| {
                        let current = index == self.step;
                        let mark = match done {
                            Done::Bound => color::GOOD,
                            Done::Kept => color::TEXT_DIM,
                            Done::Not => color::BORDER_STRONG,
                        };
                        div()
                            .id(("wheel-step", index))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .h(px(34.))
                            .px(px(16.))
                            .text_size(px(13.5))
                            .cursor_pointer()
                            .map(|row| {
                                if current {
                                    row.bg(rgb(color::ACCENT_WASH))
                                        .font_weight(FontWeight::SEMIBOLD)
                                } else {
                                    row.hover(|style| style.bg(rgb(color::RAISED)))
                                        .text_color(rgb(color::TEXT_MUTED))
                                }
                            })
                            .on_click(cx.listener(move |this, _, _, cx| this.redo(index, cx)))
                            .child(div().size(px(8.)).flex_none().rounded_full().bg(rgb(mark)))
                            .child(control.label())
                            .test_support()
                    }),
            )
    }

    fn step(&self, control: Control, cx: &mut Context<Self>) -> Div {
        let (title, text): (SharedString, SharedString) = match control {
            Control::Axis(Axis::Steering) => (
                "Turn the wheel to the left".into(),
                "About a quarter turn is enough.".into(),
            ),
            Control::Axis(Axis::Handbrake) => (
                "Pull the handbrake all the way, then let go".into(),
                MEASURED.into(),
            ),
            Control::Axis(axis) => (
                format!(
                    "Press the {} all the way down, then let go",
                    axis.label().to_lowercase()
                )
                .into(),
                MEASURED.into(),
            ),
            Control::Button(action) => (
                format!("Press the button for “{}”", action.label).into(),
                "A paddle counts as a button. The D-pad does not: the game cannot read it.".into(),
            ),
        };
        let bound = self.is_bound(control);
        let meter = matches!(control, Control::Axis(_)).then(|| {
            div().py(px(6.)).child(bar(
                0.,
                self.capture.progress(),
                if control == Control::Axis(Axis::Steering) {
                    color::LIGHT
                } else {
                    color::GOOD
                },
            ))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(18.))
                    .line_height(relative(1.3))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(muted(text))
            .children(meter)
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .mt(px(6.))
                    .when(self.guided(), |row| {
                        row.child(
                            button(
                                "wheel-skip",
                                if bound {
                                    "Keep what it is now"
                                } else {
                                    "I don't have one"
                                },
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.keep(cx))),
                        )
                    })
                    .when(bound, |row| {
                        row.child(
                            button("wheel-clear", "Take the binding off")
                                .on_click(cx.listener(|this, _, _, cx| this.clear(cx))),
                        )
                    }),
            )
    }

    /// Everything that was set up, live, the way the game will read it.
    fn tryout(&self, cx: &mut Context<Self>) -> Div {
        let rows = self.steps.iter().map(|&(control, _)| match control {
            Control::Axis(axis) => self.axis_row(axis),
            Control::Button(action) => {
                let down = binding::button_down(&self.draft, action, &self.live);
                let bound = controls::binding(&self.draft, action, InputMethod::Wheel);
                row(
                    action.label,
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(div().size(px(12.)).rounded_full().bg(rgb(if down {
                            color::GOOD
                        } else {
                            color::CHIP
                        })))
                        .child(muted(bound.unwrap_or_else(|| "Not bound".to_owned())))
                        .into_any_element(),
                )
            }
        });
        let rotation = self
            .steps
            .contains(&(Control::Axis(Axis::Steering), Done::Bound))
            .then(|| self.draft.get_number("STEER", "LOCK"))
            .flatten();
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Try it out"),
            )
            .child(muted(
                "This is what the game will see. Each pedal should fill its bar when pressed and empty it when let go.",
            ))
            .children(rows)
            .when_some(rotation, |body, degrees| {
                body.child(muted(format!(
                    "The game expects the wheel to turn {degrees}° from lock to lock. Change it under Steering if yours is set to something else."
                )))
            })
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .mt(px(6.))
                    .child(
                        button("wheel-save", "Save")
                            .light()
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    )
                    .when(!self.guided(), |row| {
                        row.child(
                            button("wheel-again", "Do it again")
                                .on_click(cx.listener(|this, _, _, cx| this.redo(0, cx))),
                        )
                    }),
            )
    }

    fn axis_row(&self, axis: Axis) -> AnyElement {
        if controls::axis(&self.draft, axis).bound_to.is_none() {
            return row(axis.label(), muted("Not bound").into_any_element());
        }
        let value = binding::axis_value(&self.draft, axis, &self.live);
        let shown = value.unwrap_or(0.);
        let (from, to, tone) = match axis {
            Axis::Steering => {
                let at = (shown + 1.) / 2.;
                (at.min(0.5), at.max(0.5), color::LIGHT)
            }
            Axis::Brake => (0., shown, color::ACCENT),
            _ => (0., shown, color::GOOD),
        };
        let figure = match (axis, value) {
            (_, None) => "–".to_owned(),
            (Axis::Steering, Some(_)) => {
                let lock = self.draft.get_number("STEER", "LOCK").unwrap_or(900.) as f32;
                format!("{:.0}°", shown * lock / 2.)
            }
            (_, Some(value)) => format!("{:.0}%", value * 100.),
        };
        row(
            axis.label(),
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(div().flex_1().child(bar(from, to, tone)))
                .child(div().w(px(48.)).flex_none().child(mono(figure, 12.)))
                .into_any_element(),
        )
    }

    fn body(&self, cx: &mut Context<Self>) -> Div {
        if !self.listed {
            return div().when(self.error.is_none(), |body| {
                body.child(muted("Looking for wheels and pedals…"))
            });
        }
        if self.live.devices().is_empty() {
            return div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .text_size(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("No wheel found"),
                )
                .child(muted(
                    "Plug it in and switch it on. Muretto goes on as soon as the game would see it.",
                ));
        }
        match self.steps.get(self.step) {
            Some(&(control, _)) => self.step(control, cx),
            None => self.tryout(cx),
        }
    }
}

const MEASURED: &str =
    "The bar may stop short of the end. However far it goes is what will count as all the way.";

fn row(name: &'static str, content: AnyElement) -> AnyElement {
    div()
        .flex()
        .items_center()
        .h(px(26.))
        .child(div().w(px(96.)).flex_none().text_size(px(13.5)).child(name))
        .child(div().flex_1().min_w_0().child(content))
        .into_any_element()
}

/// A track filled between two places, each 0 to 1.
fn bar(from: f32, to: f32, tone: u32) -> Div {
    div()
        .relative()
        .h(px(10.))
        .w_full()
        .bg(rgb(color::BG))
        .border_1()
        .border_color(rgb(color::BORDER_STRONG))
        .rounded(RADIUS)
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(relative(from.clamp(0., 1.)))
                .w(relative((to - from).clamp(0., 1.)))
                .bg(rgb(tone)),
        )
}

impl Render for WheelDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self.steps.as_slice() {
            [(control, _)] => format!("Bind {}", control.label()),
            _ => "Set up wheel".to_owned(),
        };
        let devices = self.live.devices();
        // Told also when something else is plugged in: a gamepad is no
        // reason to keep quiet about the wheel.
        let hidden = (self.listed
            && !devices
                .iter()
                .any(|device| device.product.to_uppercase().contains("044F")))
        .then(input::hidden_wheel)
        .flatten();
        let connected = devices
            .iter()
            .map(|device| device.name.as_str())
            .collect::<Vec<_>>()
            .join(" · ");
        let body = self.body(cx);

        div()
            .id("wheel-dialog")
            .track_focus(&self.focus)
            .absolute()
            .size_full()
            .top_0()
            .left_0()
            .flex()
            .items_start()
            .justify_center()
            .pt(px(120.))
            .bg(alpha(0x000000, 0.6))
            .occlude()
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(WheelEvent::Closed);
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w(px(if self.guided() { 700. } else { 520. }))
                    .bg(rgb(color::SURFACE))
                    .border_1()
                    .border_color(rgb(color::BORDER_STRONG))
                    .rounded(RADIUS)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .h(px(44.))
                            .pl(px(16.))
                            .pr(px(6.))
                            .border_b_1()
                            .border_color(rgb(color::BORDER))
                            .child(display(&title, 16.))
                            .child(
                                button("wheel-close", "Cancel").on_click(
                                    cx.listener(|_, _, _, cx| cx.emit(WheelEvent::Closed)),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .when(self.guided(), |row| row.child(self.checklist(cx)))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .min_h(px(if self.guided() { 330. } else { 150. }))
                                    .gap(GAP)
                                    .p(px(20.))
                                    .child(body)
                                    .when_some(hidden, |body, hint| body.child(notice(hint)))
                                    .when_some(self.error.clone(), |body, error| {
                                        body.child(notice(error))
                                    }),
                            ),
                    )
                    .when(!connected.is_empty(), |dialog| {
                        dialog.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .h(px(38.))
                                .px(px(16.))
                                .border_t_1()
                                .border_color(rgb(color::BORDER))
                                .child(label("Connected"))
                                .child(div().min_w_0().truncate().child(muted(connected))),
                        )
                    }),
            )
            .test_support()
    }
}

fn notice(text: impl Into<SharedString>) -> Div {
    div()
        .px(px(12.))
        .py(px(10.))
        .border_1()
        .border_color(rgb(color::ACCENT_ACTIVE))
        .rounded(RADIUS)
        .text_size(px(13.))
        .line_height(relative(1.5))
        .text_color(rgb(color::ACCENT_TEXT))
        .child(text.into())
}
