//! The rest of the game's content: showrooms, weather, in-game apps,
//! post-processing filters and fonts, as found in the game folder, and
//! taking away the ones that came as mods.

use std::path::{Path, PathBuf};

use crate::{
    Error, Install, Origin, Result,
    ini::Ini,
    io_err, lenient,
    packages::{self, content},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Extra {
    Showroom,
    Weather,
    App,
    Filter,
    Font,
}

/// A showroom: the scene cars are shown in outside a session.
#[derive(Debug, Clone, PartialEq)]
pub struct Showroom {
    pub id: String,
    pub dir: PathBuf,
    pub name: String,
    pub origin: Origin,
    /// The scene's size on disk, in bytes.
    pub size: u64,
    /// Whether it plays its own ambient sound.
    pub sound: bool,
}

/// A weather as a folder, with its whole `weather.ini`.
#[derive(Debug, Clone, PartialEq)]
pub struct WeatherFolder {
    pub id: String,
    pub dir: PathBuf,
    pub name: String,
    pub origin: Origin,
    pub settings: Ini,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppKind {
    /// `apps/python`: switched on and off in `python.ini`.
    Python,
    /// `apps/lua`: run by Custom Shaders Patch.
    Lua,
}

impl AppKind {
    pub fn label(self) -> &'static str {
        match self {
            AppKind::Python => "Python",
            AppKind::Lua => "Lua",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct App {
    /// The folder name.
    pub id: String,
    pub dir: PathBuf,
    pub kind: AppKind,
    pub name: String,
    pub version: Option<String>,
    pub author: Option<String>,
    pub description: String,
}

/// A post-processing filter: one `.ini` under `system/cfg/ppfilters`.
#[derive(Debug, Clone, PartialEq)]
pub struct Filter {
    /// The file name without `.ini`; what `video.ini` names.
    pub id: String,
    pub path: PathBuf,
    pub origin: Origin,
    pub settings: Ini,
}

/// A bitmap font for cars' digital displays: a glyph sheet and its
/// metrics, side by side in `content/fonts`.
#[derive(Debug, Clone, PartialEq)]
pub struct Font {
    pub id: String,
    pub sheet: PathBuf,
    pub metrics: PathBuf,
}

/// Everything besides cars and tracks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Extras {
    pub showrooms: Vec<Showroom>,
    pub weather: Vec<WeatherFolder>,
    pub apps: Vec<App>,
    pub filters: Vec<Filter>,
    pub fonts: Vec<Font>,
}

impl Extras {
    pub fn scan(install: &Install) -> Self {
        let root = &install.root;
        let mut showrooms: Vec<Showroom> = subdirs(&root.join("content/showroom"))
            .iter()
            .filter_map(|dir| Showroom::load(dir))
            .collect();
        showrooms.sort_by_cached_key(|s| s.name.to_lowercase());

        let mut weather: Vec<WeatherFolder> = subdirs(&install.weather_dir())
            .iter()
            .filter_map(|dir| WeatherFolder::load(dir))
            .collect();
        weather.sort_by_cached_key(|w| w.id.to_lowercase());

        let mut apps: Vec<App> = subdirs(&root.join("apps/python"))
            .iter()
            .filter(|dir| !dir.ends_with("system"))
            .filter_map(|dir| App::load(dir, AppKind::Python))
            .chain(
                subdirs(&root.join("apps/lua"))
                    .iter()
                    .filter_map(|dir| App::load(dir, AppKind::Lua)),
            )
            .collect();
        apps.sort_by_cached_key(|a| a.name.to_lowercase());

        let mut filters: Vec<Filter> = files(&root.join("system/cfg/ppfilters"))
            .into_iter()
            .filter_map(|path| Filter::load(&path))
            .collect();
        filters.sort_by_cached_key(|f| f.id.to_lowercase());

        let fonts_dir = root.join("content/fonts");
        let mut fonts: Vec<Font> = files(&fonts_dir)
            .into_iter()
            .filter(|path| {
                path.extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("txt"))
            })
            .filter_map(|metrics| {
                let sheet = metrics.with_extension("png");
                let id = stem(&metrics)?;
                sheet.is_file().then_some(Font { id, sheet, metrics })
            })
            .collect();
        fonts.sort_by_cached_key(|f| f.id.to_lowercase());

        Self {
            showrooms,
            weather,
            apps,
            filters,
            fonts,
        }
    }

    pub fn count(&self, extra: Extra) -> usize {
        match extra {
            Extra::Showroom => self.showrooms.len(),
            Extra::Weather => self.weather.len(),
            Extra::App => self.apps.len(),
            Extra::Filter => self.filters.len(),
            Extra::Font => self.fonts.len(),
        }
    }
}

impl Showroom {
    fn load(dir: &Path) -> Option<Self> {
        let id = dir.file_name()?.to_str()?.to_owned();
        let ui = lenient::read_json(&dir.join("ui/ui_showroom.json")).ok();
        let models: Vec<PathBuf> = files(dir)
            .into_iter()
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("kn5")))
            .collect();
        if ui.is_none() && models.is_empty() {
            return None;
        }
        Some(Showroom {
            name: ui
                .as_ref()
                .and_then(|ui| lenient::text(ui, "name"))
                .unwrap_or_else(|| id.clone()),
            origin: if STOCK_SHOWROOMS.contains(&id.to_lowercase().as_str()) {
                Origin::Kunos
            } else {
                Origin::Mod
            },
            size: models
                .iter()
                .filter_map(|p| std::fs::metadata(p).ok())
                .map(|m| m.len())
                .sum(),
            sound: files(dir).iter().any(|p| {
                p.extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("bank"))
            }),
            dir: dir.to_path_buf(),
            id,
        })
    }
}

impl WeatherFolder {
    fn load(dir: &Path) -> Option<Self> {
        let id = dir.file_name()?.to_str()?.to_owned();
        let bytes = std::fs::read(dir.join("weather.ini")).ok()?;
        let settings = Ini::parse(&lenient::decode(&bytes));
        Some(WeatherFolder {
            name: settings
                .get("LAUNCHER", "NAME")
                .map(str::to_owned)
                .unwrap_or_else(|| id.clone()),
            origin: if STOCK_WEATHER.contains(&id.as_str()) {
                Origin::Kunos
            } else {
                Origin::Mod
            },
            settings,
            dir: dir.to_path_buf(),
            id,
        })
    }
}

impl App {
    fn load(dir: &Path, kind: AppKind) -> Option<Self> {
        let id = dir.file_name()?.to_str()?.to_owned();
        if id.starts_with('.') {
            return None;
        }
        // Lua apps, and Python apps written for the patch, describe
        // themselves in a manifest.
        let manifest = std::fs::read(dir.join("manifest.ini"))
            .ok()
            .map(|bytes| Ini::parse(&lenient::decode(&bytes)))
            .unwrap_or_default();
        let about = |key: &str| {
            manifest
                .get("ABOUT", key)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        let runnable = match kind {
            AppKind::Python => files(dir)
                .iter()
                .any(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("py"))),
            AppKind::Lua => {
                about("NAME").is_some()
                    || files(dir)
                        .iter()
                        .any(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lua")))
            }
        };
        if !runnable {
            return None;
        }
        Some(App {
            name: about("NAME").unwrap_or_else(|| id.clone()),
            version: about("VERSION"),
            author: about("AUTHOR"),
            description: about("DESCRIPTION").unwrap_or_default(),
            dir: dir.to_path_buf(),
            kind,
            id,
        })
    }
}

impl Filter {
    fn load(path: &Path) -> Option<Self> {
        if !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("ini"))
        {
            return None;
        }
        let id = stem(path)?;
        let bytes = std::fs::read(path).ok()?;
        Some(Filter {
            origin: if STOCK_FILTERS.contains(&id.to_lowercase().as_str()) {
                Origin::Kunos
            } else {
                Origin::Mod
            },
            settings: Ini::parse(&lenient::decode(&bytes)),
            path: path.to_path_buf(),
            id,
        })
    }
}

/// Deletes a showroom, weather, app or filter. Fonts stay: cars name them
/// and nothing says which.
pub fn remove(install: &Install, extras: &Extras, extra: Extra, id: &str) -> Result<()> {
    let target = match extra {
        Extra::Showroom => extras
            .showrooms
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.dir.clone()),
        Extra::Weather => extras
            .weather
            .iter()
            .find(|w| w.id == id)
            .map(|w| w.dir.clone()),
        Extra::App => extras
            .apps
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.dir.clone()),
        Extra::Filter => extras
            .filters
            .iter()
            .find(|f| f.id == id)
            .map(|f| f.path.clone()),
        Extra::Font => None,
    }
    .ok_or_else(|| Error::Content(format!("{id} cannot be removed.")))?;
    // Only ever inside the game folder.
    if !target.starts_with(&install.root) || target == install.root {
        return Err(Error::Content(format!("{id} is not in the game folder.")));
    }
    if target.is_dir() {
        std::fs::remove_dir_all(&target).map_err(io_err(&target))?;
    } else {
        std::fs::remove_file(&target).map_err(io_err(&target))?;
    }
    // What Muretto installed has a receipt, which goes too.
    let receipt = match extra {
        Extra::App => extras
            .apps
            .iter()
            .find(|a| a.id == id)
            .map(|a| content::app_receipt_id(a.kind, id)),
        Extra::Filter => Some(content::filter_receipt_id(id)),
        _ => None,
    };
    if let Some(receipt) = receipt {
        packages::uninstall(&install.root, &receipt)?;
    }
    Ok(())
}

/// The weather that ships with the game.
const STOCK_WEATHER: &[&str] = &[
    "1_heavy_fog",
    "2_light_fog",
    "3_clear",
    "4_mid_clear",
    "5_light_clouds",
    "6_mid_clouds",
    "7_heavy_clouds",
];

const STOCK_SHOWROOMS: &[&str] = &["beach", "hangar", "industrial", "showroom", "studio_white"];

const STOCK_FILTERS: &[&str] = &[
    "b&w",
    "blue_steel",
    "default",
    "default_bright",
    "default_dark",
    "movie",
    "natural",
    "photographic",
    "sepia",
    "vintage",
];

fn stem(path: &Path) -> Option<String> {
    Some(path.file_stem()?.to_str()?.to_owned())
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    entries(dir).into_iter().filter(|p| p.is_dir()).collect()
}

fn files(dir: &Path) -> Vec<PathBuf> {
    entries(dir).into_iter().filter(|p| p.is_file()).collect()
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    paths
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packages::tests::temp_dir;

    fn game(name: &str) -> Install {
        let root = temp_dir(name).join("game");
        let write = |path: &str, contents: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        };
        write(
            "content/showroom/beach/ui/ui_showroom.json",
            r#"{"name": "Beach"}"#,
        );
        write("content/showroom/beach/beach.kn5", "12345");
        write("content/showroom/garage/garage.kn5", "1");
        write("content/showroom/garage/garage.bank", "");
        write("content/showroom/empty/readme.txt", "");
        write(
            "content/weather/3_clear/weather.ini",
            "[LAUNCHER]\nNAME=Clear ; shown\nTEMPERATURE_COEFF=1\n",
        );
        write(
            "content/weather/sol_storm/weather.ini",
            "[CLOUDS]\nCOVER=1\n",
        );
        write("apps/python/system/system.py", "");
        write("apps/python/gMeter/gMeter.py", "");
        write("apps/python/notes/readme.txt", "");
        write(
            "apps/lua/Pit Wall/manifest.ini",
            "[ABOUT]\nNAME = Pit Wall\nAUTHOR = x4fab\nVERSION = 1.2\nDESCRIPTION = Live timing.\n",
        );
        write(
            "system/cfg/ppfilters/default.ini",
            "[TONEMAPPING]\nFUNCTION=1\n",
        );
        write("system/cfg/ppfilters/Moody.ini", "[COLOR]\nSATURATION=80\n");
        write("system/cfg/ppfilters/notes.txt", "");
        write("content/fonts/digital.txt", "0\n");
        write("content/fonts/digital.png", "");
        write("content/fonts/orphan.txt", "0\n");
        Install::at(root, None)
    }

    #[test]
    fn everything_besides_cars_and_tracks_is_found() {
        let install = game("extras-found");
        let extras = Extras::scan(&install);
        let ids = |list: Vec<&str>| list.join(",");
        assert_eq!(
            ids(extras.showrooms.iter().map(|s| s.id.as_str()).collect()),
            "beach,garage"
        );
        assert_eq!(extras.showrooms[0].origin, Origin::Kunos);
        assert_eq!(extras.showrooms[0].size, 5);
        assert!(extras.showrooms[1].sound);
        assert_eq!(extras.showrooms[1].origin, Origin::Mod);

        assert_eq!(extras.weather[0].name, "Clear");
        assert_eq!(extras.weather[1].name, "sol_storm");
        assert_eq!(extras.weather[1].origin, Origin::Mod);

        // The game's own `system` and a folder with no script are not apps.
        assert_eq!(
            ids(extras.apps.iter().map(|a| a.id.as_str()).collect()),
            "gMeter,Pit Wall"
        );
        let lua = &extras.apps[1];
        assert_eq!(lua.kind, AppKind::Lua);
        assert_eq!(lua.version.as_deref(), Some("1.2"));
        assert_eq!(lua.description, "Live timing.");

        assert_eq!(
            ids(extras.filters.iter().map(|f| f.id.as_str()).collect()),
            "default,Moody"
        );
        assert_eq!(
            extras.filters[1].settings.get("COLOR", "SATURATION"),
            Some("80")
        );
        assert_eq!(extras.filters[1].origin, Origin::Mod);

        assert_eq!(
            ids(extras.fonts.iter().map(|f| f.id.as_str()).collect()),
            "digital"
        );
    }

    #[test]
    fn mods_are_removed_and_fonts_are_kept() {
        let install = game("extras-removed");
        let extras = Extras::scan(&install);
        remove(&install, &extras, Extra::Filter, "Moody").unwrap();
        remove(&install, &extras, Extra::App, "Pit Wall").unwrap();
        remove(&install, &extras, Extra::Showroom, "garage").unwrap();
        assert!(remove(&install, &extras, Extra::Font, "digital").is_err());
        assert!(remove(&install, &extras, Extra::Weather, "../cars").is_err());
        let after = Extras::scan(&install);
        assert_eq!(after.filters.len(), 1);
        assert_eq!(after.apps.len(), 1);
        assert_eq!(after.showrooms.len(), 1);
        assert_eq!(after.fonts.len(), 1);
        assert!(
            install
                .root
                .join("system/cfg/ppfilters/default.ini")
                .is_file()
        );
    }
}
