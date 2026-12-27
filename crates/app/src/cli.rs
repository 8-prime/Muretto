//! Muretto from a terminal: starting a session and listing what is
//! installed, without opening the window.

use std::{
    fmt::Write as _,
    io::{IsTerminal as _, Write as _},
    process::ExitCode,
    time::{Duration, SystemTime},
};

use clap::{
    Args, Parser, Subcommand,
    builder::{PossibleValuesParser, TypedValueParser},
    value_parser,
};
use muretto_core::{
    Car, Install, Library, SessionConfig, Skin, Track, TrackLayout, Weather, input, launch,
    packages::{Progress, vk_renderer},
    session::{AssistPreset, Assists, SessionMode, TIME_FLOWS, format_time, hours},
    settings::{self, Config},
    track_light::{Light, Lights, Place, Program},
};

/// A launcher and content manager for Assetto Corsa.
///
/// Opens the Muretto window when no command is given.
#[derive(Debug, Parser)]
#[command(name = "muretto", version)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Start the game in a single-player session
    Drive(Box<Drive>),
    /// List the installed cars
    Cars {
        /// Only those with all these words in their name or id
        search: Vec<String>,
    },
    /// List the installed tracks and their layouts
    Tracks {
        /// Only those with all these words in their name or id
        search: Vec<String>,
    },
    /// List a car's skins
    Skins {
        /// The car: its id, its name, or words that pick out just one
        car: String,
    },
    /// List the installed weather
    Weather,
    /// Prepare the light of tracks for the Vulkan renderer
    Light(PrepareLight),
}

/// Prepare the light of tracks for the Vulkan renderer
///
/// It computes once per layout how light gets around, in seconds for a short
/// track and minutes for a long one. Done here, the first drive need not wait
/// for it. Lists how it stands with every layout when no track is given.
#[derive(Debug, Args)]
pub struct PrepareLight {
    /// The track, see `muretto tracks`
    track: Option<String>,
    /// Only this layout of it [default: all of them]
    #[arg(short, long, requires = "track")]
    layout: Option<String>,
    /// Whatever is not ready, of all tracks
    #[arg(short, long, conflicts_with = "track")]
    all: bool,
}

/// Start the game in a single-player session
///
/// Cars, tracks, skins, layouts and weather go by id, name, or any words that
/// pick out just one. What is not given starts as it does in the window.
/// Waits until the game closes.
#[derive(Debug, Args)]
#[command(after_help = "Examples:
  muretto drive hotlap --car ks_porsche_911_gt3_r_2016 --track spa
  muretto drive race --car \"458 gt2\" --track \"brands hatch\" --layout gp --laps 5")]
pub struct Drive {
    /// What to drive
    #[arg(default_value = "race", value_parser = one_of(&SessionMode::ALL, SessionMode::label))]
    mode: SessionMode,
    /// See `muretto cars`
    #[arg(short, long)]
    car: Option<String>,
    /// See `muretto skins <CAR>` [default: the car's first]
    #[arg(short, long)]
    skin: Option<String>,
    /// See `muretto tracks`
    #[arg(short, long)]
    track: Option<String>,
    /// See `muretto tracks` [default: the track's first]
    #[arg(short, long)]
    layout: Option<String>,
    /// Race length, in modes that have one
    #[arg(long, value_parser = value_parser!(u32).range(1..=999))]
    laps: Option<u32>,
    /// Other cars on track, in modes that have them
    #[arg(long, value_parser = value_parser!(u32).range(1..))]
    opponents: Option<u32>,
    /// How fast the opponents are, in percent
    #[arg(long, value_name = "PERCENT", value_parser = value_parser!(u32).range(70..=100))]
    ai_strength: Option<u32>,
    /// Time of day, 08:00 to 18:00; any time with the Vulkan renderer
    #[arg(long, value_name = "HH:MM", value_parser = parse_time)]
    time: Option<u32>,
    /// How many times faster than a clock the day passes
    #[arg(long, value_name = "TIMES", value_parser = value_parser!(u32).range(1..=MOST_TIME_FLOW))]
    time_flow: Option<u32>,
    /// See `muretto weather`
    #[arg(long)]
    weather: Option<String>,
    /// Driving aids; kept for next time, like in the window
    #[arg(long, value_parser = one_of(&AssistPreset::ALL, AssistPreset::label))]
    assists: Option<AssistPreset>,
}

const MOST_TIME_FLOW: i64 = TIME_FLOWS[TIME_FLOWS.len() - 1] as i64;

/// Takes one of `all` by its label, written "time-attack".
fn one_of<T: Copy + Send + Sync + 'static>(
    all: &'static [T],
    label: fn(T) -> &'static str,
) -> impl TypedValueParser<Value = T> {
    let name = move |value: T| label(value).to_lowercase().replace(' ', "-");
    PossibleValuesParser::new(all.iter().map(|value| name(*value))).map(move |given| {
        *all.iter()
            .find(|value| name(**value) == given)
            .expect("clap accepts only the names listed")
    })
}

fn parse_time(text: &str) -> Result<u32, String> {
    let two_digits = |part: &str| {
        (matches!(part.len(), 1 | 2) && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse::<u32>().ok())
            .flatten()
    };
    text.split_once(':')
        .and_then(|(hours, minutes)| Some((two_digits(hours)?, two_digits(minutes)?)))
        .filter(|(hours, minutes)| *hours < 24 && *minutes < 60)
        .map(|(hours, minutes)| hours * 3600 + minutes * 60)
        .ok_or_else(|| "expected a time such as 14:30".to_owned())
}

/// Release builds on Windows have no console of their own: borrow the one
/// Muretto was started from, if any, so there is somewhere to print.
#[cfg(windows)]
pub fn attach_console() {
    use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    if std::env::args_os().len() > 1 {
        // SAFETY: only changes which console this process belongs to. It
        // fails when there is none, or already one, and both are fine.
        let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
}

pub fn run(command: Command) -> ExitCode {
    match execute(command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            let _ = writeln!(std::io::stderr(), "error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn execute(command: Command) -> Result<(), String> {
    let install = Install::discover().map_err(|e| e.to_string())?;
    let library = Library::scan(&install);
    match command {
        Command::Drive(options) => return drive(&install, &library, &options),
        Command::Light(options) => return light(&install, &library, &options),
        Command::Cars { search } => print(&list_cars(&library, &search.join(" "))),
        Command::Tracks { search } => print(&list_tracks(&library, &search.join(" "))),
        Command::Skins { car } => print(&list_skins(find_car(&library, &car)?)),
        Command::Weather => print(&table(
            library.weather.iter().map(|w| [&*w.id, &*w.name].into()),
        )),
    }
    Ok(())
}

/// Prints `text`; a reader that stops early, such as `head`, is no error.
fn print(text: &str) {
    let _ = std::io::stdout().write_all(text.as_bytes());
}

fn drive(install: &Install, library: &Library, options: &Drive) -> Result<(), String> {
    let night = vk_renderer::has_night(install);
    let session = session(library, &Config::load(install), night, options)?;
    let car = library.car(&session.car_id).map_or("", |car| &car.name);
    let track = library.track(&session.track_id).map_or("", |track| {
        &track.layout(session.layout_id.as_deref()).full_name
    });
    print(&format!("{}: {car} at {track}\n", session.summary(library)));

    let started = SystemTime::now();
    let mut child = launch::start(install, library, &session, &input::DirectInput)
        .map_err(|e| e.to_string())?;
    print("The game is starting. This command ends when it closes.\n");
    let status = loop {
        match child.try_wait() {
            Ok(None) => std::thread::sleep(Duration::from_millis(500)),
            Ok(Some(status)) => break status,
            Err(error) => return Err(format!("Lost track of the game: {error}")),
        }
    };
    launch::outcome(install, started, status).map_err(|e| e.to_string())
}

fn light(install: &Install, library: &Library, options: &PrepareLight) -> Result<(), String> {
    let renderer = vk_renderer::installed(install)
        .filter(|renderer| renderer.bakes)
        .ok_or("no Vulkan renderer is installed that can prepare light")?;
    let lights = Lights::default_path().ok_or("there is no folder to keep light in")?;
    let lights = Lights::new(lights);
    let chosen = match &options.track {
        Some(track) => vec![find_track(library, track)?],
        None => library.tracks.iter().filter(|track| track.owned).collect(),
    };
    let only = match &options.layout {
        Some(layout) => Some(pick("layout", &chosen[0].layouts, layout)?),
        None => None,
    };
    let layouts = chosen.iter().flat_map(|track| {
        let layouts = track.layouts.iter();
        layouts.map(|layout| (*track, layout))
    });
    let layouts = layouts
        .filter(|(_, layout)| only.is_none_or(|only| std::ptr::eq(only, *layout)))
        .map(|(track, layout)| (layout, Place::new(track, layout.id.as_deref())));

    if options.track.is_none() && !options.all {
        let states: Vec<(Place, String)> = layouts
            .map(|(_, place)| {
                let state = match lights.light(&place, &renderer.version) {
                    Light::Ready(0) => "none needed".to_owned(),
                    Light::Ready(bytes) => format!("ready, {} MB", bytes.div_ceil(1_000_000)),
                    Light::Unchecked(_) => "not checked".to_owned(),
                    Light::Missing => "missing".to_owned(),
                };
                (place, state)
            })
            .collect();
        print(&table(states.iter().map(|(place, state)| {
            [&*place.track, place.layout.as_deref().unwrap_or("-"), state].into()
        })));
        return Ok(());
    }

    let mut failed = 0;
    for (layout, place) in layouts {
        let name = layout.full_name.trim();
        if matches!(lights.light(&place, &renderer.version), Light::Ready(_)) {
            print(&format!("{name}: ready\n"));
            continue;
        }
        let progress = Progress::default();
        let result = std::thread::scope(|scope| {
            let work = scope.spawn(|| lights.prepare(install, &Program, &place, &progress));
            while !work.is_finished() {
                if std::io::stdout().is_terminal() {
                    let done = 100. * progress.fraction().unwrap_or(0.);
                    print(&format!("\r{name}: {done:.0} % "));
                    let _ = std::io::stdout().flush();
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            work.join().expect("preparing light does not panic")
        });
        let start = match std::io::stdout().is_terminal() {
            true => "\r",
            false => "",
        };
        match result {
            Ok(()) => print(&format!("{start}{name}: ready\n")),
            Err(error) => {
                failed += 1;
                print(&format!("{start}{name}: failed\n"));
                let _ = writeln!(std::io::stderr(), "error: {error}");
            }
        }
    }
    match failed {
        0 => Ok(()),
        1 => Err("the light of 1 layout is missing".to_owned()),
        n => Err(format!("the light of {n} layouts is missing")),
    }
}

/// The session the window would open with, changed by `options`.
fn session(
    library: &Library,
    config: &Config,
    night: bool,
    options: &Drive,
) -> Result<SessionConfig, String> {
    let mut session = SessionConfig::first_run(library)
        .ok_or("the game has no car or no track that can be driven")?;
    if config.has_own(settings::ASSISTS) {
        session.assists = Assists::from_ini(config.file(settings::ASSISTS), &session.assists);
    }

    session.mode = options.mode;
    if let Some(car) = &options.car {
        session.set_car(find_car(library, car)?);
    }
    if let Some(skin) = &options.skin {
        let car = library.car(&session.car_id).expect("just chosen");
        session.skin_id = pick("skin", &car.skins, skin)?.id.clone();
    }
    if let Some(track) = &options.track {
        session.set_track(find_track(library, track)?);
    }
    let track = library.track(&session.track_id).expect("just chosen");
    if let Some(layout) = &options.layout {
        session.layout_id = pick("layout", &track.layouts, layout)?.id.clone();
    }

    let mode = session.mode;
    let refuse = |option: &str| Err(format!("{option} has no meaning in {}", mode.label()));
    if let Some(laps) = options.laps {
        if !mode.has_laps() {
            return refuse("--laps");
        }
        session.laps = laps;
    }
    if let Some(opponents) = options.opponents {
        if !mode.has_opponents() {
            return refuse("--opponents");
        }
        let max = session.max_opponents(library);
        if opponents > max {
            return Err(format!(
                "{} has room for {max} opponents at most",
                track.layout(session.layout_id.as_deref()).full_name
            ));
        }
        session.opponents = opponents;
    }
    if let Some(strength) = options.ai_strength {
        if !mode.has_opponents() {
            return refuse("--ai-strength");
        }
        session.ai_strength = strength;
    }
    if let Some(time) = options.time {
        let (first, last) = hours(night);
        if !(first..=last).contains(&time) {
            return Err(format!(
                "the game can only light {} to {}",
                format_time(first),
                format_time(last)
            ));
        }
        session.time_seconds = time;
    }
    if let Some(flow) = options.time_flow {
        session.time_multiplier = flow;
    }
    if let Some(weather) = &options.weather {
        session.weather_id = pick("weather", &library.weather, weather)?.id.clone();
    }
    if let Some(preset) = options.assists {
        session.assists = preset.assists();
    }
    session.fit(library);
    Ok(session)
}

/// Something the player can name on the command line.
trait Named {
    fn id(&self) -> &str;
    fn name(&self) -> &str;
}

macro_rules! named {
    ($($kind:ty),*) => {$(
        impl Named for $kind {
            fn id(&self) -> &str {
                &self.id
            }
            fn name(&self) -> &str {
                &self.name
            }
        }
    )*};
}
named!(Car, Track, Skin, Weather);

impl Named for TrackLayout {
    /// The layout beside others that has no id goes by its name.
    fn id(&self) -> &str {
        self.id.as_deref().unwrap_or(&self.name)
    }
    fn name(&self) -> &str {
        &self.name
    }
}

impl<T: Named> Named for &T {
    fn id(&self) -> &str {
        (*self).id()
    }
    fn name(&self) -> &str {
        (*self).name()
    }
}

fn find_car<'a>(library: &'a Library, given: &str) -> Result<&'a Car, String> {
    let owned: Vec<&Car> = library.cars.iter().filter(|car| car.owned).collect();
    pick("car", &owned, given).copied()
}

fn find_track<'a>(library: &'a Library, given: &str) -> Result<&'a Track, String> {
    let owned: Vec<&Track> = library.tracks.iter().filter(|track| track.owned).collect();
    pick("track", &owned, given).copied()
}

/// The one item meant by `given`: the one with that id, else with that name,
/// else the only one its words fit.
fn pick<'a, T: Named>(what: &str, items: &'a [T], given: &str) -> Result<&'a T, String> {
    let wanted = given.trim().to_lowercase();
    if wanted.is_empty() {
        return Err(format!("no {what} given"));
    }
    if let Some(item) = items.iter().find(|item| item.id().to_lowercase() == wanted) {
        return Ok(item);
    }
    let mut found: Vec<&T> = items
        .iter()
        .filter(|item| item.name().to_lowercase() == wanted)
        .collect();
    if found.is_empty() {
        found = items.iter().filter(|item| fits(*item, &wanted)).collect();
    }
    match found[..] {
        [item] => Ok(item),
        [] => Err(format!("no installed {what} matches \"{given}\"")),
        _ => {
            const SHOWN: usize = 10;
            let mut message = format!("\"{given}\" fits more than one {what}:\n");
            message += &table(
                found
                    .iter()
                    .take(SHOWN)
                    .map(|item| ["  ", item.id(), item.name()].into()),
            );
            if found.len() > SHOWN {
                let _ = writeln!(message, "    and {} more", found.len() - SHOWN);
            }
            Err(message.trim_end().to_owned())
        }
    }
}

/// Whether every word of `search` is in the item's name or id.
fn fits(item: &impl Named, search: &str) -> bool {
    let text = format!("{} {}", item.name(), item.id()).to_lowercase();
    search
        .to_lowercase()
        .split_whitespace()
        .all(|word| text.contains(word))
}

fn list_cars(library: &Library, search: &str) -> String {
    let cars = library.cars.iter().filter(|car| car.owned);
    let rows: Vec<(&Car, String)> = cars
        .filter(|car| fits(*car, search))
        .map(|car| (car, car.class_label()))
        .collect();
    table(
        rows.iter()
            .map(|(car, class)| [&*car.id, &*car.name, class].into()),
    )
}

fn list_tracks(library: &Library, search: &str) -> String {
    let tracks = library.tracks.iter().filter(|track| track.owned);
    let rows: Vec<(&Track, String)> = tracks
        .filter(|track| fits(*track, search))
        .map(|track| {
            let layouts: Vec<&str> = match &track.layouts[..] {
                [_] => Vec::new(),
                layouts => layouts.iter().map(Named::id).collect(),
            };
            (track, layouts.join(", "))
        })
        .collect();
    table(
        rows.iter()
            .map(|(track, layouts)| [&*track.id, &*track.name, layouts].into()),
    )
}

fn list_skins(car: &Car) -> String {
    let labels: Vec<String> = car.skins.iter().map(Skin::label).collect();
    let rows = car.skins.iter().zip(&labels);
    table(rows.map(|(skin, label)| [&*skin.id, label].into()))
}

/// Rows with their columns lined up, two spaces apart.
fn table<'a>(rows: impl Iterator<Item = Vec<&'a str>>) -> String {
    // Names in the wild hold line breaks and stray spaces.
    let rows: Vec<Vec<String>> = rows
        .map(|row| {
            row.into_iter()
                .map(|cell| match cell.trim() {
                    "" => cell.to_owned(),
                    _ => cell.split_whitespace().collect::<Vec<_>>().join(" "),
                })
                .collect()
        })
        .collect();
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..columns)
        .map(|column| {
            rows.iter()
                .filter_map(|row| row.get(column))
                .map(|cell| cell.chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut text = String::new();
    for row in &rows {
        let mut line = String::new();
        for (cell, width) in row.iter().zip(&widths) {
            let _ = write!(line, "{cell:<width$}  ");
        }
        text += line.trim_end();
        text.push('\n');
    }
    text
}
