//! The light of tracks for the Vulkan renderer. It computes once per track
//! layout how light gets around, which takes from seconds to minutes, and
//! keeps that in a file. Without the file it does so at the first start on
//! the track, while the game goes on with its own picture. A program that
//! comes with the renderer does the same ahead of time.
//!
//! Only the renderer knows whether a file still fits. Loading a track to find
//! that out takes seconds, so Muretto notes for which version of the renderer
//! and of the track the program last said so.

use std::{
    ffi::OsStr,
    io::{BufRead as _, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, RecvTimeoutError},
    time::{Duration, UNIX_EPOCH},
};

use serde_json::{Value, json};

use crate::{
    Error, Install, Result, Track,
    install::Runtime,
    io_err, launch,
    packages::{Progress, Stage, vk_renderer},
};

/// How often the player's wish to stop is looked at.
const PATIENCE: Duration = Duration::from_millis(150);
/// A kilometre of track takes about so much room.
const BYTES_PER_KM: f64 = 32e6;
/// Of tracks that do not say how long they are.
const USUAL_KM: f64 = 4.;

/// A layout of a track.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Place {
    /// The track's folder.
    pub dir: PathBuf,
    pub track: String,
    /// `None` for tracks with a single layout.
    pub layout: Option<String>,
}

impl Place {
    pub fn new(track: &Track, layout: Option<&str>) -> Self {
        Self {
            dir: track.dir.clone(),
            track: track.id.clone(),
            layout: layout.map(str::to_owned),
        }
    }

    /// Every layout of `track`.
    pub fn all(track: &Track) -> impl Iterator<Item = Self> {
        let layouts = track.layouts.iter();
        layouts.map(|layout| Self::new(track, layout.id.as_deref()))
    }

    /// The renderer's name for its light.
    fn name(&self) -> String {
        match &self.layout {
            Some(layout) => format!("track-{}-{layout}", self.track),
            None => format!("track-{}", self.track),
        }
    }

    /// Changes when the files do that the light is computed from.
    fn stamp(&self) -> String {
        let of_layout = self.layout.as_ref().map(|layout| self.dir.join(layout));
        let lines = [Some(&self.dir), of_layout.as_ref()].into_iter().flatten();
        let files = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                let extension = path.extension().and_then(OsStr::to_str);
                extension
                    .is_some_and(|e| e.eq_ignore_ascii_case("kn5") || e.eq_ignore_ascii_case("ini"))
            })
            .chain(lines.map(|dir| dir.join("ai/fast_lane.ai")));
        let (mut count, mut bytes, mut newest) = (0, 0, 0);
        for meta in files.filter_map(|path| std::fs::metadata(path).ok()) {
            count += 1;
            bytes += meta.len();
            let changed = meta.modified().ok();
            let changed = changed.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
            newest = newest.max(changed.map_or(0, |time| time.as_secs()));
        }
        format!("{count}-{bytes}-{newest}")
    }
}

/// How it stands with the light of a layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Light {
    /// The renderer finds it, in a file of so many bytes. None at all for
    /// tracks without a line for the AI, which have no such light.
    Ready(u64),
    /// There is a file, but nobody asked the renderer since it, the track or
    /// the file changed. It may well still fit.
    Unchecked(u64),
    Missing,
}

/// What computes the light. The real one is [`Program`]; tests supply their
/// own.
pub trait Baker: Send + Sync {
    /// Makes sure that the file is in `cache`. Returns whether the track has
    /// such light at all.
    fn bake(
        &self,
        install: &Install,
        place: &Place,
        cache: &Path,
        progress: &Progress,
    ) -> Result<bool>;
}

/// The files with light, in the renderer's own folder for them.
#[derive(Debug, Clone)]
pub struct Lights {
    cache: PathBuf,
}

impl Lights {
    pub fn new(cache: PathBuf) -> Self {
        Self { cache }
    }

    /// The folder that the renderer is told to use.
    pub fn default_path() -> Option<PathBuf> {
        dirs::cache_dir().map(|dir| dir.join("ac-vk"))
    }

    fn file(&self, place: &Place) -> PathBuf {
        self.cache.join(format!("{}.light", place.name()))
    }

    fn note(&self, place: &Place) -> PathBuf {
        self.cache.join(format!("{}.json", place.name()))
    }

    /// `renderer` is the version installed.
    pub fn light(&self, place: &Place, renderer: &str) -> Light {
        let bytes = std::fs::metadata(self.file(place)).ok().map(|m| m.len());
        let note: Value = std::fs::read(self.note(place))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let fits = note["renderer"] == renderer
            && note["bytes"].as_u64() == Some(bytes.unwrap_or(0))
            && note["track"] == place.stamp();
        match (fits, bytes) {
            (true, bytes) => Light::Ready(bytes.unwrap_or(0)),
            (false, Some(bytes)) => Light::Unchecked(bytes),
            (false, None) => Light::Missing,
        }
    }

    /// Computes the light of `place` unless it is there, which `baker` finds
    /// out.
    pub fn prepare(
        &self,
        install: &Install,
        baker: &dyn Baker,
        place: &Place,
        progress: &Progress,
    ) -> Result<()> {
        let renderer = vk_renderer::installed(install)
            .filter(|renderer| renderer.bakes)
            .ok_or_else(|| {
                Error::Launch(
                    "The Vulkan renderer installed cannot prepare light. Update it under Settings › Vulkan renderer."
                        .to_owned(),
                )
            })?;
        std::fs::create_dir_all(&self.cache).map_err(io_err(&self.cache))?;
        // As it was before, in case it changes meanwhile.
        let stamp = place.stamp();
        let there = baker.bake(install, place, &self.cache, progress)?;
        let bytes = match there {
            true => {
                let file = self.file(place);
                std::fs::metadata(&file).map_err(io_err(&file))?.len()
            }
            false => 0,
        };
        let note = json!({ "renderer": renderer.version, "track": stamp, "bytes": bytes });
        let path = self.note(place);
        std::fs::write(&path, note.to_string()).map_err(io_err(&path))
    }

    /// Frees the room the light takes. The renderer computes it again when it
    /// is needed.
    pub fn remove(&self, place: &Place) -> Result<()> {
        for path in [self.note(place), self.file(place)] {
            match std::fs::remove_file(&path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(io_err(&path)(error));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// How much room the light of a layout will take, roughly.
pub fn expected_bytes(length_m: Option<f64>) -> u64 {
    (length_m.map_or(USUAL_KM, |m| m / 1000.) * BYTES_PER_KM) as u64
}

/// The program that comes with the renderer. Under Proton it runs in the
/// game's prefix: light computed by a Linux program differs in the last
/// digits, and the renderer would not take it.
pub struct Program;

impl Baker for Program {
    fn bake(
        &self,
        install: &Install,
        place: &Place,
        cache: &Path,
        progress: &Progress,
    ) -> Result<bool> {
        run(command(install, place, cache)?, progress)
    }
}

fn command(install: &Install, place: &Place, cache: &Path) -> Result<Command> {
    let program = vk_renderer::baker(install);
    let mut command = match &install.runtime {
        Runtime::Native => Command::new(&program),
        Runtime::Proton { .. } => {
            // See `input`: the output of `run` gets lost.
            let mut command = launch::proton(install, "runinprefix")?;
            command.arg(&program).env_remove("PROTON_LOG");
            command
        }
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
        .arg("--until-input-ends")
        .arg(vk_renderer::windows_path(install, &place.dir))
        .arg(place.layout.as_deref().unwrap_or_default())
        .env("ACVK_CACHE", vk_renderer::windows_path(install, cache))
        .env("ACVK_ASSETS", vk_renderer::assets(install));
    Ok(command)
}

/// What the program prints.
#[derive(Debug, PartialEq)]
enum Line {
    Progress(f32),
    Done(bool),
    Failed(String),
}

impl Line {
    fn parse(line: &str) -> Option<Self> {
        let (word, rest) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
        Some(match word {
            "progress" => Self::Progress(rest.parse().ok()?),
            "ready" => Self::Done(true),
            "none" => Self::Done(false),
            "error" => Self::Failed(rest.to_owned()),
            _ => return None,
        })
    }
}

fn run(mut command: Command, progress: &Progress) -> Result<bool> {
    const WHOLE: u64 = 1000;
    // How far it is, it says once it has read the track.
    progress.begin(Stage::Baking, None);
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| Error::Launch(format!("Could not start the light program: {e}")))?;
    // It stops when this end of its input closes, also if Muretto is gone.
    let mut input = child.stdin.take();
    let output = child.stdout.take().expect("the output is piped");
    let (sender, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(output).split(b'\n').map_while(|l| l.ok()) {
            if let Some(line) = Line::parse(&String::from_utf8_lossy(&line))
                && sender.send(line).is_err()
            {
                break;
            }
        }
    });
    let mut result = None;
    loop {
        if progress.is_cancelled() {
            input = None;
        }
        match lines.recv_timeout(PATIENCE) {
            Ok(Line::Progress(done)) => {
                if progress.total().is_none() {
                    progress.begin(Stage::Baking, Some(WHOLE));
                }
                progress.reach((done.clamp(0., 1.) * WHOLE as f32) as u64);
            }
            Ok(Line::Done(there)) => result = Some(Ok(there)),
            Ok(Line::Failed(reason)) => {
                result = Some(Err(Error::Launch(format!(
                    "The light could not be computed: {reason}"
                ))));
            }
            Err(RecvTimeoutError::Timeout) => {}
            // It has ended.
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(input);
    let _ = child.wait();
    match result {
        Some(result) => result,
        None if progress.is_cancelled() => Err(Error::Cancelled),
        None => Err(Error::Launch(
            "The light program stopped unexpectedly.".to_owned(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::tests::temp_dir;

    /// Writes a file at once.
    struct Fake;

    impl Baker for Fake {
        fn bake(&self, _: &Install, place: &Place, cache: &Path, _: &Progress) -> Result<bool> {
            if place.track == "strip" {
                return Ok(false);
            }
            std::fs::write(cache.join(format!("{}.light", place.name())), "light").unwrap();
            Ok(true)
        }
    }

    fn renderer(install: &Install, version: &str, bakes: bool) {
        let write = |path: &str, text: String| {
            let path = install.root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("acvk/acvk_hook.dll", "acvk-hook".into());
        write("acvk/acvk-bake.exe", "program".into());
        write("acvk/package.json", format!(r#"{{"bake": {bakes}}}"#));
        write(
            ".muretto/packages/ac-vk-renderer.json",
            format!(r#"{{"version": "{version}", "files": []}}"#),
        );
    }

    fn game(name: &str) -> (PathBuf, Install, Lights) {
        let dir = temp_dir(name);
        let install = Install::at(dir.join("steamapps/common/assettocorsa"), None);
        for track in ["spa", "strip"] {
            let track = install.tracks_dir().join(track);
            std::fs::create_dir_all(&track).unwrap();
            std::fs::write(track.join("model.kn5"), "model").unwrap();
        }
        let lights = Lights::new(dir.join("cache"));
        (dir, install, lights)
    }

    fn place(install: &Install, track: &str, layout: Option<&str>) -> Place {
        Place {
            dir: install.tracks_dir().join(track),
            track: track.to_owned(),
            layout: layout.map(str::to_owned),
        }
    }

    #[test]
    fn light_is_ready_until_the_renderer_the_track_or_the_file_changes() {
        let (dir, install, lights) = game("light-state");
        renderer(&install, "v1", true);
        let spa = place(&install, "spa", None);
        assert_eq!(lights.light(&spa, "v1"), Light::Missing);
        let prepare = || lights.prepare(&install, &Fake, &spa, &Progress::new());
        prepare().unwrap();
        assert_eq!(lights.light(&spa, "v1"), Light::Ready(5));
        // Other layouts have their own.
        let short = place(&install, "spa", Some("short"));
        assert_eq!(lights.light(&short, "v1"), Light::Missing);

        assert_eq!(lights.light(&spa, "v2"), Light::Unchecked(5));
        std::fs::write(spa.dir.join("model.kn5"), "another model").unwrap();
        assert_eq!(lights.light(&spa, "v1"), Light::Unchecked(5));
        prepare().unwrap();
        assert_eq!(lights.light(&spa, "v1"), Light::Ready(5));
        // The game has computed it itself since.
        std::fs::write(lights.file(&spa), "more light").unwrap();
        assert_eq!(lights.light(&spa, "v1"), Light::Unchecked(10));

        lights.remove(&spa).unwrap();
        lights.remove(&spa).unwrap();
        assert_eq!(lights.light(&spa, "v1"), Light::Missing);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tracks_without_such_light_are_ready_too() {
        let (dir, install, lights) = game("light-none");
        renderer(&install, "v1", true);
        let strip = place(&install, "strip", None);
        lights
            .prepare(&install, &Fake, &strip, &Progress::new())
            .unwrap();
        assert_eq!(lights.light(&strip, "v1"), Light::Ready(0));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn builds_without_the_program_are_refused() {
        let (dir, install, lights) = game("light-old");
        renderer(&install, "v1", false);
        let spa = place(&install, "spa", None);
        let error = lights
            .prepare(&install, &Fake, &spa, &Progress::new())
            .unwrap_err();
        assert!(error.to_string().contains("Update it"), "{error}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_lines_of_the_program_are_understood() {
        assert_eq!(Line::parse("progress 0.250\r"), Some(Line::Progress(0.25)));
        assert_eq!(Line::parse("ready\r"), Some(Line::Done(true)));
        assert_eq!(Line::parse("none"), Some(Line::Done(false)));
        assert_eq!(
            Line::parse("error no such track"),
            Some(Line::Failed("no such track".into()))
        );
        assert_eq!(Line::parse("note anything"), None);
        assert_eq!(Line::parse(""), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_is_followed_and_stopped() {
        let shell = |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            command
        };
        let progress = Progress::new();
        let script = "echo progress 0.5; echo ready";
        assert!(run(shell(script), &progress).unwrap());
        assert_eq!(progress.fraction(), Some(0.5));
        assert!(!run(shell("echo none"), &Progress::new()).unwrap());
        let failed = run(shell("echo error it is broken"), &Progress::new()).unwrap_err();
        assert!(failed.to_string().ends_with("it is broken"));
        assert!(run(shell("exit 1"), &Progress::new()).is_err());

        // `cat` ends when its input does.
        let progress = Progress::new();
        progress.cancel();
        let stopped = run(shell("cat"), &progress);
        assert!(matches!(stopped, Err(Error::Cancelled)));
    }

    #[test]
    fn long_tracks_need_more_room() {
        assert!(expected_bytes(Some(20_800.)) > 600_000_000);
        assert!(expected_bytes(None) > 100_000_000);
    }
}
