//! Preparing the light of tracks for the Vulkan renderer: a queue that the
//! Content section fills, and a drive that waits for its track. One instance,
//! shared by every screen.

use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

use gpui_kit::{Context, Entity, SharedString, Subscription};
use muretto_core::{
    Error, Library, Track,
    packages::Progress,
    track_light::{Baker, Light, Lights, Place, expected_bytes},
};

use crate::{
    game::{Game, Launch},
    job::Job,
};

/// A layout to prepare, and what to call it.
#[derive(Debug, Clone, PartialEq)]
struct Item {
    place: Place,
    name: SharedString,
}

struct Running {
    item: Item,
    job: Job,
    /// Told to stop; what comes next was settled then.
    stopped: bool,
}

/// How far the work is, for whoever shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Working {
    pub name: SharedString,
    /// `None` while the track is being read.
    pub fraction: Option<f32>,
    /// How many wait after this one.
    pub left: usize,
}

pub struct Lighting {
    game: Entity<Game>,
    /// `None` where there is no folder for them.
    lights: Option<Lights>,
    baker: Arc<dyn Baker>,
    known: HashMap<Place, Light>,
    queue: VecDeque<Item>,
    running: Option<Running>,
    /// The drive that waits for its track.
    driving: Option<Place>,
    failed: HashMap<Place, SharedString>,
    /// The game was running when last looked at.
    in_game: bool,
    /// It runs for a server, which the online screen starts itself.
    on_server: bool,
    /// The library revision that `known` was read for.
    revision: u64,
    _game_changes: Subscription,
}

impl Lighting {
    pub fn new(
        game: Entity<Game>,
        lights: Option<Lights>,
        baker: Arc<dyn Baker>,
        cx: &mut Context<Self>,
    ) -> Self {
        let _game_changes = cx.observe(&game, |this, game, cx| {
            let state = game.read(cx);
            let (in_game, revision) = (state.launch == Launch::Started, state.installed_revision);
            let closed = std::mem::replace(&mut this.in_game, in_game) && !in_game;
            // The game may have computed light itself.
            if closed || revision != this.revision {
                this.revision = revision;
                this.look(cx);
            }
            if closed {
                this.next(cx);
            }
        });
        let mut lighting = Self {
            game,
            lights,
            baker,
            known: HashMap::new(),
            queue: VecDeque::new(),
            running: None,
            driving: None,
            failed: HashMap::new(),
            in_game: false,
            on_server: false,
            revision: 0,
            _game_changes,
        };
        lighting.look(cx);
        lighting
    }

    /// Whether the renderer installed can prepare light.
    pub fn is_offered(&self, cx: &gpui_kit::App) -> bool {
        self.lights.is_some() && self.renderer(cx).is_some()
    }

    /// The version of the renderer, if it can prepare light.
    fn renderer(&self, cx: &gpui_kit::App) -> Option<String> {
        let renderer = self.game.read(cx).renderer.as_ref();
        renderer.filter(|r| r.bakes).map(|r| r.version.clone())
    }

    /// Reads from disk how it stands with every layout.
    fn look(&mut self, cx: &mut Context<Self>) {
        self.known.clear();
        if let (Some(lights), Some(renderer)) = (&self.lights, self.renderer(cx)) {
            let library = self.game.read(cx).library.clone();
            let places = drivable(&library).flat_map(Place::all);
            self.known = places
                .map(|place| {
                    let light = lights.light(&place, &renderer);
                    (place, light)
                })
                .collect();
        }
        cx.notify();
    }

    fn look_at(&mut self, place: &Place, cx: &mut Context<Self>) {
        if let (Some(lights), Some(renderer)) = (&self.lights, self.renderer(cx)) {
            let light = lights.light(place, &renderer);
            self.known.insert(place.clone(), light);
        }
        cx.notify();
    }

    pub fn light(&self, place: &Place) -> Light {
        self.known.get(place).copied().unwrap_or(Light::Missing)
    }

    /// Why it could not be prepared the last time.
    pub fn failure(&self, place: &Place) -> Option<&SharedString> {
        self.failed.get(place)
    }

    /// How many layouts are ready, and how many there are.
    pub fn count(&self) -> (usize, usize) {
        let ready = self.known.values().filter(|l| matches!(l, Light::Ready(_)));
        (ready.count(), self.known.len())
    }

    /// How much room the light that is missing will take, roughly.
    pub fn missing_bytes(&self, cx: &gpui_kit::App) -> u64 {
        let library = self.game.read(cx).library.clone();
        let layouts = drivable(&library).flat_map(|track| {
            let lengths = track.layouts.iter().map(|layout| layout.length_m);
            Place::all(track).zip(lengths)
        });
        layouts
            .filter(|(place, _)| self.light(place) == Light::Missing)
            .map(|(_, length)| expected_bytes(length))
            .sum()
    }

    pub fn working(&self) -> Option<Working> {
        let running = self.running.as_ref().filter(|running| !running.stopped)?;
        Some(Working {
            name: running.item.name.clone(),
            fraction: running.job.progress.fraction(),
            left: self.queue.len(),
        })
    }

    /// The work on `place`, if it is under way.
    pub fn working_on(&self, place: &Place) -> Option<&Arc<Progress>> {
        let running = self.running.as_ref().filter(|running| !running.stopped)?;
        (running.item.place == *place).then_some(&running.job.progress)
    }

    pub fn is_waiting(&self, place: &Place) -> bool {
        self.queue.iter().any(|item| item.place == *place)
    }

    /// How many wait in all.
    pub fn waiting(&self) -> usize {
        self.queue.len()
    }

    /// Whether a drive waits for the light of its track.
    pub fn is_driving(&self) -> bool {
        self.driving.is_some()
    }

    /// Prepares the light of one layout.
    pub fn prepare(&mut self, track: &Track, layout: Option<&str>, cx: &mut Context<Self>) {
        self.add(item(track, layout), false);
        self.next(cx);
    }

    /// Prepares whatever is not ready, of all tracks.
    pub fn prepare_all(&mut self, cx: &mut Context<Self>) {
        let library = self.game.read(cx).library.clone();
        for track in drivable(&library) {
            for place in Place::all(track) {
                if !matches!(self.light(&place), Light::Ready(_)) {
                    self.add(item(track, place.layout.as_deref()), false);
                }
            }
        }
        self.next(cx);
    }

    fn add(&mut self, item: Item, first: bool) {
        self.failed.remove(&item.place);
        let running = self.running.as_ref();
        if running.is_some_and(|r| !r.stopped && r.item == item) {
            return;
        }
        self.queue.retain(|other| *other != item);
        match first {
            true => self.queue.push_front(item),
            false => self.queue.push_back(item),
        }
    }

    /// Stops the work, and forgets what waits, also a drive.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.driving = None;
        self.queue.clear();
        self.halt();
        cx.notify();
    }

    /// Has the work under way end. Returns what it was for.
    fn halt(&mut self) -> Option<Item> {
        let running = self.running.as_mut().filter(|running| !running.stopped)?;
        running.stopped = true;
        running.job.progress.cancel();
        Some(running.item.clone())
    }

    /// Frees the room that the light of a layout takes.
    pub fn remove(&mut self, place: &Place, cx: &mut Context<Self>) {
        if let Some(lights) = &self.lights
            && let Err(error) = lights.remove(place)
        {
            self.failed.insert(place.clone(), error.to_string().into());
        }
        self.look_at(place, cx);
    }

    /// Starts the game, once the light of the track is ready if the renderer
    /// is to draw it.
    pub fn drive(&mut self, cx: &mut Context<Self>) {
        if self.in_game || self.on_server {
            self.game.update(cx, |game, cx| game.drive(cx));
            return;
        }
        let game = self.game.read(cx);
        let draws = game.renderer.as_ref().is_some_and(|r| r.chosen && r.bakes);
        let item = item(game.track(), game.session().layout_id.as_deref());
        // The files may have changed since.
        self.look_at(&item.place, cx);
        if self.lights.is_none() || !draws || matches!(self.light(&item.place), Light::Ready(_)) {
            self.start_game(cx);
            return;
        }
        self.driving = Some(item.place.clone());
        if self.working_on(&item.place).is_none() {
            // It goes first, and the others go on when the game has closed.
            if let Some(other) = self.halt() {
                self.add(other, true);
            }
            self.add(item, true);
        }
        self.next(cx);
    }

    /// Starts the game that waits without the light. The renderer then
    /// computes it while the game shows its own picture.
    pub fn skip(&mut self, cx: &mut Context<Self>) {
        if self.driving.take().is_some() {
            self.halt();
            self.start_game(cx);
        }
    }

    /// The game has the processor to itself: what is left waits for its end.
    fn start_game(&mut self, cx: &mut Context<Self>) {
        self.driving = None;
        if let Some(item) = self.halt() {
            self.add(item, true);
        }
        self.game.update(cx, |game, cx| game.drive(cx));
        self.in_game = true;
        cx.notify();
    }

    /// Told whenever a game on a server may have started or ended.
    pub fn set_on_server(&mut self, running: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.on_server, running) == running {
            return;
        }
        if running {
            if let Some(item) = self.halt() {
                self.add(item, true);
            }
        } else {
            self.look(cx);
            self.next(cx);
        }
    }

    fn next(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if self.running.is_some() || self.in_game || self.on_server {
            return;
        }
        let Some(lights) = self.lights.clone() else {
            return;
        };
        let Some(item) = self.queue.pop_front() else {
            return;
        };
        let (baker, place) = (self.baker.clone(), item.place.clone());
        let install = self.game.read(cx).install.clone();
        let job = Job::start(
            item.name.clone(),
            install,
            cx,
            move |install, progress| lights.prepare(install, &*baker, &place, progress),
            |this, result, cx| this.finished(result, cx),
        );
        self.running = Some(Running {
            item,
            job,
            stopped: false,
        });
    }

    fn finished(&mut self, result: muretto_core::Result<()>, cx: &mut Context<Self>) {
        let Some(Running { item, stopped, .. }) = self.running.take() else {
            return;
        };
        self.look_at(&item.place, cx);
        if let Err(error) = result
            && !matches!(error, Error::Cancelled)
        {
            self.failed
                .insert(item.place.clone(), error.to_string().into());
        }
        // Without the light, the game starts all the same: the renderer can
        // compute it too.
        if !stopped && self.driving.as_ref() == Some(&item.place) {
            self.start_game(cx);
        }
        self.next(cx);
    }
}

fn drivable(library: &Library) -> impl Iterator<Item = &Track> {
    library.tracks.iter().filter(|track| track.owned)
}

fn item(track: &Track, layout: Option<&str>) -> Item {
    Item {
        place: Place::new(track, layout),
        name: match track.layouts.len() {
            1 => track.name.clone().into(),
            _ => format!("{} · {}", track.name, track.layout(layout).name).into(),
        },
    }
}
