//! Looking after the cars and tracks already in the game folder: switching
//! them off without losing them, switching them back on, and removing them.
//!
//! A car or track that is off sits in `content/cars-off` or
//! `content/tracks-off`, beside the folder the game reads, so the game no
//! longer sees it and nothing about it changes.

use std::path::{Path, PathBuf};

use crate::{
    Car, Error, Install, Result, Track, io_err, online::offers::Kind, packages,
    packages::content::receipt_id,
};

/// Cars and tracks that are switched off.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Disabled {
    pub cars: Vec<Car>,
    pub tracks: Vec<Track>,
}

impl Disabled {
    /// Reads what is switched off, sorted by name as the library is.
    pub fn scan(install: &Install) -> Self {
        let mut cars: Vec<Car> = subdirs(&off_dir(install, Kind::Car))
            .iter()
            .filter_map(|dir| Car::load(dir))
            .collect();
        cars.sort_by_cached_key(|car| car.name.to_lowercase());
        let mut tracks: Vec<Track> = subdirs(&off_dir(install, Kind::Track))
            .iter()
            .filter_map(|dir| Track::load(dir))
            .collect();
        tracks.sort_by_cached_key(|track| track.name.to_lowercase());
        Self { cars, tracks }
    }
}

/// Where the game looks for content of this kind.
pub fn on_dir(install: &Install, kind: Kind) -> PathBuf {
    match kind {
        Kind::Car => install.cars_dir(),
        Kind::Track => install.tracks_dir(),
    }
}

/// Where content of this kind waits while it is switched off.
pub fn off_dir(install: &Install, kind: Kind) -> PathBuf {
    let on = on_dir(install, kind);
    let name = on
        .file_name()
        .map(|name| format!("{}-off", name.to_string_lossy()))
        .unwrap_or_else(|| "off".to_owned());
    on.with_file_name(name)
}

/// Moves a car or track out of the game's sight.
pub fn disable(install: &Install, kind: Kind, id: &str) -> Result<()> {
    shift(&on_dir(install, kind), &off_dir(install, kind), id)
}

/// Puts a switched-off car or track back where the game finds it.
pub fn enable(install: &Install, kind: Kind, id: &str) -> Result<()> {
    shift(&off_dir(install, kind), &on_dir(install, kind), id)
}

/// Deletes a car or track, switched on or off, and anything Muretto kept
/// about installing it.
pub fn remove(install: &Install, kind: Kind, id: &str) -> Result<()> {
    let name = checked(id)?;
    let dir = [on_dir(install, kind), off_dir(install, kind)]
        .into_iter()
        .map(|parent| parent.join(name))
        .find(|dir| dir.is_dir())
        .ok_or_else(|| missing(id))?;
    std::fs::remove_dir_all(&dir).map_err(io_err(&dir))?;
    // The folder is gone already; this only drops the receipt.
    let _ = packages::uninstall(&install.root, &receipt_id(kind, id));
    Ok(())
}

fn shift(from: &Path, to: &Path, id: &str) -> Result<()> {
    let id = checked(id)?;
    let source = from.join(id);
    if !source.is_dir() {
        return Err(missing(id));
    }
    let target = to.join(id);
    if target.exists() {
        return Err(Error::Content(format!(
            "There is already a folder called {id} in {}. Move one of the two away first.",
            to.display()
        )));
    }
    std::fs::create_dir_all(to).map_err(io_err(to))?;
    std::fs::rename(&source, &target).map_err(io_err(&target))?;
    // Leave no empty -off folder behind.
    if from
        .file_name()
        .is_some_and(|n| n.to_string_lossy().ends_with("-off"))
    {
        let _ = std::fs::remove_dir(from);
    }
    Ok(())
}

/// A folder name, never a path that leads somewhere else.
fn checked(id: &str) -> Result<&str> {
    let plain = !id.is_empty()
        && id != "."
        && id != ".."
        && !id.contains(['/', '\\'])
        && Path::new(id).components().count() == 1;
    if plain {
        Ok(id)
    } else {
        Err(Error::Content(format!(
            "{id:?} is not a content folder name."
        )))
    }
}

fn missing(id: &str) -> Error {
    Error::Content(format!("{id} is no longer in the game folder."))
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Library, packages::tests::temp_dir};

    fn game(name: &str) -> Install {
        let root = temp_dir(name).join("game");
        let write = |path: &str, contents: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        };
        write("content/cars/red_car/ui/ui_car.json", r#"{"name": "Red"}"#);
        write("content/cars/red_car/data.acd", "");
        write(
            "content/cars/blue_car/ui/ui_car.json",
            r#"{"name": "Blue"}"#,
        );
        write(
            "content/tracks/loop/ui/ui_track.json",
            r#"{"name": "Loop"}"#,
        );
        write("content/tracks/loop/loop.kn5", "");
        Install::at(root, None)
    }

    #[test]
    fn a_car_switched_off_leaves_the_library_and_comes_back_unchanged() {
        let install = game("collection-toggle");
        disable(&install, Kind::Car, "red_car").unwrap();
        let library = Library::scan(&install);
        assert!(library.car("red_car").is_none());
        let off = Disabled::scan(&install);
        assert_eq!(off.cars.len(), 1);
        assert_eq!(off.cars[0].name, "Red");
        assert!(
            install
                .root
                .join("content/cars-off/red_car/data.acd")
                .is_file()
        );

        enable(&install, Kind::Car, "red_car").unwrap();
        assert!(Library::scan(&install).car("red_car").is_some());
        assert!(Disabled::scan(&install).cars.is_empty());
        assert!(!install.root.join("content/cars-off").exists());
    }

    #[test]
    fn a_name_taken_on_the_other_side_is_not_overwritten() {
        let install = game("collection-clash");
        disable(&install, Kind::Track, "loop").unwrap();
        let again = install.root.join("content/tracks/loop/ui/ui_track.json");
        std::fs::create_dir_all(again.parent().unwrap()).unwrap();
        std::fs::write(&again, r#"{"name": "Another loop"}"#).unwrap();
        let error = enable(&install, Kind::Track, "loop").unwrap_err();
        assert!(error.to_string().contains("already a folder called loop"));
        assert!(
            install
                .root
                .join("content/tracks-off/loop/loop.kn5")
                .is_file()
        );
    }

    #[test]
    fn removing_takes_the_folder_on_or_off_and_its_receipt() {
        let install = game("collection-remove");
        let receipt = install.root.join(".muretto/packages/car-blue_car.json");
        std::fs::create_dir_all(receipt.parent().unwrap()).unwrap();
        std::fs::write(
            &receipt,
            r#"{"version": "", "files": ["content/cars/blue_car/ui/ui_car.json"]}"#,
        )
        .unwrap();
        remove(&install, Kind::Car, "blue_car").unwrap();
        assert!(!install.root.join("content/cars/blue_car").exists());
        assert!(!receipt.exists());

        disable(&install, Kind::Car, "red_car").unwrap();
        remove(&install, Kind::Car, "red_car").unwrap();
        assert!(!install.root.join("content/cars-off/red_car").exists());
        assert!(install.root.join("content/tracks/loop").exists());
    }

    #[test]
    fn names_that_are_paths_are_refused() {
        let install = game("collection-paths");
        for id in ["", "..", "../cars", "a/b", "."] {
            assert!(remove(&install, Kind::Car, id).is_err(), "{id:?}");
            assert!(disable(&install, Kind::Car, id).is_err(), "{id:?}");
        }
        assert!(install.root.join("content/cars/red_car").exists());
    }
}
