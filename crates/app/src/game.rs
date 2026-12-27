//! The installed game and the session being prepared for it. One instance,
//! shared by every screen.

use std::{
    process::Child,
    sync::Arc,
    time::{Duration, SystemTime},
};

use gpui_kit::{Context, SharedString};
use muretto_core::{
    Car, Install, Library, SessionConfig, Skin, Track, TrackLayout, input, launch,
    packages::{csp, vk_renderer},
    session::{Assists, SessionMode, hours},
    settings::{self, Config},
};

#[derive(Debug, Clone, PartialEq)]
pub enum Launch {
    Idle,
    /// The game is starting or running.
    Started,
    Failed(SharedString),
}

pub struct Game {
    pub install: Install,
    pub library: Arc<Library>,
    pub launch: Launch,
    /// Custom Shaders Patch as last seen in the game folder.
    pub patch: Option<csp::Installed>,
    /// Muretto's fix that lets the patch work under Proton.
    pub proton_fix: csp::ProtonFix,
    /// The Vulkan renderer, and whether the game draws with it.
    pub renderer: Option<vk_renderer::Installed>,
    /// Goes up whenever the mods in the game folder may have changed, so
    /// views that read them from disk know when to look again.
    pub installed_revision: u64,
    /// The game's own settings files.
    pub config: Config,
    /// Why the last change to them could not be written.
    pub config_error: Option<SharedString>,
    /// The wheels and pedals plugged in.
    pub input: Arc<dyn input::Source>,
    session: SessionConfig,
    /// The game was asked to start and has not got going yet.
    starting: bool,
}

impl Game {
    /// `None` when the install has no car or track that can be driven.
    pub fn new(install: Install, library: Library, input: Arc<dyn input::Source>) -> Option<Self> {
        let mut session = SessionConfig::first_run(&library)?;
        let config = Config::load(&install);
        // Assists set in the game's files last time carry over.
        if config.has_own(settings::ASSISTS) {
            session.assists = Assists::from_ini(config.file(settings::ASSISTS), &session.assists);
        }
        Some(Self {
            config,
            config_error: None,
            patch: csp::installed(&install),
            proton_fix: csp::proton_fix(&install),
            renderer: vk_renderer::installed(&install),
            installed_revision: 0,
            install,
            library: Arc::new(library),
            launch: Launch::Idle,
            input,
            session,
            starting: false,
        })
    }

    /// Looks at the game folder again, after something was installed,
    /// removed or switched.
    pub fn refresh_installed(&mut self, cx: &mut Context<Self>) {
        self.patch = csp::installed(&self.install);
        self.proton_fix = csp::proton_fix(&self.install);
        self.renderer = vk_renderer::installed(&self.install);
        let (first, last) = self.hours();
        self.session.time_seconds = self.session.time_seconds.clamp(first, last);
        self.installed_revision += 1;
        cx.notify();
    }

    /// Takes a fresh reading of the game's content, after cars or tracks
    /// were added.
    pub fn set_library(&mut self, library: Library, cx: &mut Context<Self>) {
        // A car, track or weather switched off or removed cannot stay in
        // the session.
        let fallback = SessionConfig::first_run(&library);
        let session = &mut self.session;
        if let Some(fallback) = fallback {
            if library.car(&session.car_id).is_none_or(|car| !car.owned) {
                session.car_id = fallback.car_id;
                session.skin_id = fallback.skin_id;
            }
            if library
                .track(&session.track_id)
                .is_none_or(|track| !track.owned)
            {
                session.track_id = fallback.track_id;
                session.layout_id = fallback.layout_id;
            }
        }
        self.library = Arc::new(library);
        self.installed_revision += 1;
        self.session.fit(&self.library);
        cx.notify();
    }

    /// Changes the game's settings files. The change is written at once.
    pub fn configure(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Config, &Install) -> muretto_core::Result<()>,
    ) -> muretto_core::Result<()> {
        let result = change(&mut self.config, &self.install);
        cx.notify();
        result
    }

    /// Changes the assists, and keeps them for next time in the game's
    /// `assists.ini`.
    pub fn set_assists(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Assists),
    ) -> muretto_core::Result<()> {
        self.edit(cx, |session| change(&mut session.assists));
        let ini = self.session.assists.to_ini();
        self.config.replace(settings::ASSISTS, ini)
    }

    /// Whether the next start loads Custom Shaders Patch: it is installed,
    /// and the Vulkan renderer does not take its place.
    pub fn patch_runs(&self) -> bool {
        self.patch.is_some() && self.renderer_alone().is_none()
    }

    /// The Vulkan renderer, if it draws the next session by itself.
    fn renderer_alone(&self) -> Option<&vk_renderer::Installed> {
        let renderer = self.renderer.as_ref();
        renderer.filter(|r| r.chosen && !r.needs_patch)
    }

    /// The first and the last time that the next session may start at.
    pub fn hours(&self) -> (u32, u32) {
        hours(self.renderer_alone().is_some_and(|r| r.night))
    }

    pub fn session(&self) -> &SessionConfig {
        &self.session
    }

    pub fn car(&self) -> &Car {
        self.library
            .car(&self.session.car_id)
            .expect("the session's car is in the library")
    }

    pub fn skin(&self) -> Option<&Skin> {
        self.car().skin(&self.session.skin_id)
    }

    pub fn track(&self) -> &Track {
        self.library
            .track(&self.session.track_id)
            .expect("the session's track is in the library")
    }

    pub fn layout(&self) -> &TrackLayout {
        self.track().layout(self.session.layout_id.as_deref())
    }

    /// Changes the session, then brings dependent values back into range.
    pub fn edit(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut SessionConfig)) {
        change(&mut self.session);
        self.session.fit(&self.library);
        self.launch = Launch::Idle;
        cx.notify();
    }

    pub fn set_mode(&mut self, mode: SessionMode, cx: &mut Context<Self>) {
        self.edit(cx, |session| session.mode = mode);
    }

    pub fn set_car(&mut self, id: &str, cx: &mut Context<Self>) {
        let library = self.library.clone();
        if let Some(car) = library.car(id).filter(|car| car.owned) {
            self.edit(cx, |session| session.set_car(car));
        }
    }

    pub fn set_track(&mut self, id: &str, cx: &mut Context<Self>) {
        let library = self.library.clone();
        if let Some(track) = library.track(id).filter(|track| track.owned) {
            self.edit(cx, |session| session.set_track(track));
        }
    }

    /// Reads the settings files again: the game saves some of them itself,
    /// and a start may renumber the wheel's bindings.
    pub fn reload_config(&mut self, cx: &mut Context<Self>) {
        self.config.reload();
        cx.notify();
    }

    /// Writes the session and starts the simulator.
    pub fn drive(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.starting, true) {
            return;
        }
        self.launch = Launch::Started;
        let (library, session) = (self.library.clone(), self.session.clone());
        let input = self.input.clone();
        run(
            self.install.clone(),
            cx,
            move |install| launch::start(install, &library, &session, &*input),
            |this, launch, cx| {
                this.starting = false;
                this.launch = launch;
                this.reload_config(cx);
            },
        );
        cx.notify();
    }
}

/// Starts the game with `start`, away from the window because finding the
/// player's wheel takes a moment, and follows it until it closes. `told`
/// hears that it started, then how it went: idle again, or why it failed.
/// A game that does not start at all is only a failure.
pub fn run<T: 'static>(
    install: Install,
    cx: &mut Context<T>,
    start: impl FnOnce(&Install) -> muretto_core::Result<Child> + Send + 'static,
    told: impl Fn(&mut T, Launch, &mut Context<T>) + 'static,
) {
    cx.spawn(async move |this, cx| {
        let started = SystemTime::now();
        let spawned = cx.background_executor().spawn({
            let install = install.clone();
            async move { start(&install) }
        });
        let mut child = match spawned.await {
            Ok(child) => child,
            Err(error) => {
                let failed = Launch::Failed(error.to_string().into());
                let _ = this.update(cx, |this, cx| told(this, failed, cx));
                return;
            }
        };
        let _ = this.update(cx, |this, cx| told(this, Launch::Started, cx));
        // Looking once a second holds no thread for however long the game runs.
        let status = loop {
            match child.try_wait() {
                Ok(None) => cx.background_executor().timer(Duration::from_secs(1)).await,
                Ok(Some(status)) => break Some(status),
                Err(_) => break None,
            }
        };
        let launch = match status.map(|status| launch::outcome(&install, started, status)) {
            Some(Err(error)) => Launch::Failed(error.to_string().into()),
            _ => Launch::Idle,
        };
        let _ = this.update(cx, |this, cx| told(this, launch, cx));
    })
    .detach();
}
