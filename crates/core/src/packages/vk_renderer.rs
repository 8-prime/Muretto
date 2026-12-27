//! The Vulkan renderer (`ac-vk-renderer`): a DLL that draws the 3D scene in
//! place of the game's own picture, under the game's interface.
//!
//! It comes from the GitHub releases of its repository. Installed, it lies in
//! the game's `acvk` folder and does nothing. Choosing it puts its DLL beside
//! `acs.exe` as `dinput8.dll`, which the game loads by itself; choosing the
//! game's own picture takes that file away again. That file is therefore all
//! there is to remember about the choice.
//!
//! It takes the place of Custom Shaders Patch: while it is chosen, the game
//! starts without the patch, which stays installed. The first builds are an
//! exception: they learn where the cars and the camera are from a Lua app
//! that runs in the patch. `package.json` says which kind a build is.

use std::{
    ffi::OsString,
    fs::File,
    path::{Path, PathBuf},
};

use serde_json::Value;
use sha2::{Digest as _, Sha256};

use super::{
    Progress, Receipt, Replaced, Staged, csp, download, downloads_dir, fetch_text, uninstall,
};
use crate::{
    Error, Install, Result, ini::Ini, install::Runtime, io_err, lenient, track_light::Lights,
};

pub const ID: &str = "ac-vk-renderer";
const REPOSITORY: &str = "8-prime/ac-vk-renderer";
/// The file of a release that is laid out like the game folder.
const ASSET: &str = "acvk-assettocorsa.zip";

const FOLDER: &str = "acvk";
const HOOK: &str = "acvk/acvk_hook.dll";
const PACKAGE: &str = "acvk/package.json";
/// Computes the light of a track ahead of the first drive on it.
const BAKER: &str = "acvk/acvk-bake.exe";
const LUA_APP: &str = "apps/lua/AcvkState/";
/// What `acs.exe` loads the hook as.
pub(crate) const LOADER: &str = "dinput8.dll";
/// Part of the names the hook writes into its log, which tells it from
/// another mod's `dinput8.dll`.
const MARKER: &[u8] = b"acvk-hook";
/// The agreement on files and variables between the renderer and Muretto
/// that this version keeps: see [`environment`].
const INTERFACE: u64 = 1;

/// The renderer as found in the game folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub version: String,
    /// The game draws with it when started.
    pub chosen: bool,
    /// It works only with Custom Shaders Patch running.
    pub needs_patch: bool,
    /// It sees the other drivers on a server.
    pub online: bool,
    /// It has a night, which the game does not.
    pub night: bool,
    /// It can prepare the light of tracks; see [`crate::track_light`].
    pub bakes: bool,
}

/// What draws a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Draws {
    /// The game itself, with Custom Shaders Patch if that is installed.
    Game,
    /// The renderer, which Custom Shaders Patch tells where everything is.
    VulkanOverPatch,
    /// The renderer alone, with Custom Shaders Patch left out.
    Vulkan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// The release's tag, such as "v0.1.0-pre.2".
    pub version: String,
    /// The day it came out, such as "2026-12-27".
    pub published: String,
    pub size_bytes: Option<u64>,
    /// Hex SHA-256 of the archive, when GitHub names one.
    pub sha256: Option<String>,
    pub url: String,
}

/// Where builds come from. The real one is [`GitHub`]; tests supply their
/// own.
pub trait Source: Send + Sync {
    /// The builds on offer, newest first.
    fn releases(&self) -> Result<Vec<Release>>;
    /// Downloads the archive of `release` to `to`.
    fn fetch(&self, release: &Release, to: &Path, progress: &Progress) -> Result<()>;
}

/// The releases of the renderer's repository.
pub struct GitHub;

impl Source for GitHub {
    fn releases(&self) -> Result<Vec<Release>> {
        let url = format!("https://api.github.com/repos/{REPOSITORY}/releases?per_page=50");
        parse_releases(&fetch_text(&url)?)
    }

    fn fetch(&self, release: &Release, to: &Path, progress: &Progress) -> Result<()> {
        download(&release.url, to, release.size_bytes, progress)
    }
}

/// Reads GitHub's list of releases. Those without an archive for the game
/// folder, such as the renderer's first, are left out.
fn parse_releases(text: &str) -> Result<Vec<Release>> {
    let list: Vec<Value> = serde_json::from_str(text)
        .map_err(|e| Error::Network(format!("GitHub's list of releases is not readable: {e}")))?;
    let mut releases: Vec<(String, Release)> = list
        .iter()
        .filter(|release| release["draft"] != true)
        .filter_map(|release| {
            let asset = release["assets"]
                .as_array()?
                .iter()
                .find(|asset| asset["name"] == ASSET)?;
            let text = |value: &Value| value.as_str().map(str::to_owned);
            let published = text(&release["published_at"])?;
            Some((
                published.clone(),
                Release {
                    version: text(&release["tag_name"])?,
                    published: published.split('T').next()?.to_owned(),
                    size_bytes: asset["size"].as_u64(),
                    sha256: asset["digest"]
                        .as_str()
                        .and_then(|digest| digest.strip_prefix("sha256:"))
                        .map(str::to_lowercase),
                    url: text(&asset["browser_download_url"])?,
                },
            ))
        })
        .collect();
    // Times in ISO 8601 sort as text.
    releases.sort_by(|(a, _), (b, _)| b.cmp(a));
    Ok(releases.into_iter().map(|(_, release)| release).collect())
}

/// The renderer in this game folder, if it was installed by Muretto.
pub fn installed(install: &Install) -> Option<Installed> {
    let receipt = Receipt::load(&install.root, ID)?;
    let package = package(install);
    install.root.join(HOOK).is_file().then(|| Installed {
        version: receipt.version,
        chosen: chosen(install),
        needs_patch: needs_patch(&package),
        online: sees_servers(&package),
        night: package["night"] == true,
        bakes: package["bake"] == true && baker(install).is_file(),
    })
}

/// Where the program is that prepares light, if the build has one.
pub(crate) fn baker(install: &Install) -> PathBuf {
    install.root.join(BAKER)
}

/// The renderer's own textures, as the game sees the path. Light depends on
/// them, so everything that computes it must use the same.
pub(crate) fn assets(install: &Install) -> OsString {
    windows_path(install, &install.root.join(FOLDER).join("assets"))
}

/// What `package.json` says about a build.
fn package(install: &Install) -> Value {
    std::fs::read(install.root.join(PACKAGE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Builds from before the package said so all need the patch.
fn needs_patch(package: &Value) -> bool {
    package["needs_csp"] != false
}

/// The game's files name only the player's own car on a server, so builds
/// that do not say otherwise leave everyone else out of the picture.
fn sees_servers(package: &Value) -> bool {
    package["online"] == true
}

/// What draws the next session, which is on a server if `online`.
pub fn draws(install: &Install, online: bool) -> Draws {
    let package = package(install);
    if !chosen(install) || online && !sees_servers(&package) {
        Draws::Game
    } else if needs_patch(&package) {
        Draws::VulkanOverPatch
    } else {
        Draws::Vulkan
    }
}

/// Whether sessions may be at night: only the renderer has one.
pub fn has_night(install: &Install) -> bool {
    draws(install, false) == Draws::Vulkan && package(install)["night"] == true
}

/// Whether the game draws with the renderer when started.
pub fn chosen(install: &Install) -> bool {
    std::fs::read(install.root.join(LOADER)).is_ok_and(|bytes| is_hook(&bytes))
}

fn is_hook(bytes: &[u8]) -> bool {
    bytes.windows(MARKER.len()).any(|window| window == MARKER)
}

/// Downloads `release` and installs it over whatever is there.
pub fn install(
    install: &Install,
    source: &dyn Source,
    release: &Release,
    progress: &Progress,
) -> Result<Installed> {
    let archive = downloads_dir(&install.root).join(format!("{ID}.zip"));
    let result = source
        .fetch(release, &archive, progress)
        .and_then(|()| match &release.sha256 {
            Some(expected) => check(&archive, expected),
            None => Ok(()),
        })
        .and_then(|()| install_from_file(install, &archive, progress));
    let _ = std::fs::remove_file(&archive);
    let _ = std::fs::remove_dir(downloads_dir(&install.root));
    result
}

fn check(archive: &Path, expected: &str) -> Result<()> {
    let mut hasher = Sha256::new();
    let mut file = File::open(archive).map_err(io_err(archive))?;
    std::io::copy(&mut file, &mut hasher).map_err(io_err(archive))?;
    let found: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if found != expected {
        return Err(Error::Archive(
            "The download is damaged: its checksum is not the one GitHub names. Try again."
                .to_owned(),
        ));
    }
    Ok(())
}

/// Installs a build the player already has. The first one is chosen straight
/// away if the patch it needs is there; an update keeps the choice.
pub fn install_from_file(
    install: &Install,
    archive: &Path,
    progress: &Progress,
) -> Result<Installed> {
    let belongs = |path: &str| path.starts_with(&format!("{FOLDER}/")) || path.starts_with(LUA_APP);
    let staged = Staged::unpack(&install.root, ID, archive, belongs, progress)?;
    let package: Value = staged
        .read(PACKAGE)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .filter(|_| staged.contains(HOOK))
        .ok_or_else(|| {
            Error::Archive(format!(
                "This archive is not a build of the Vulkan renderer for the game folder. Its releases have one named {ASSET}."
            ))
        })?;
    if package["interface"].as_u64() != Some(INTERFACE) {
        return Err(Error::Archive(
            "This build of the Vulkan renderer needs another version of Muretto. Update Muretto, or install another build."
                .to_owned(),
        ));
    }
    if !staged.read(HOOK).is_some_and(|hook| is_hook(&hook)) {
        return Err(Error::Archive(
            "The DLL in this archive is not the Vulkan renderer's.".to_owned(),
        ));
    }
    let version = package["version"].as_str().unwrap_or("Unknown").to_owned();

    let choose = match installed(install) {
        Some(before) => before.chosen,
        None => {
            let runs = package["needs_csp"] == false || csp::installed(install).is_some();
            runs && !is_blocked(install)
        }
    };
    staged.install(ID, &version, Replaced::Kept, progress)?;
    if choose {
        self::choose(install)?;
    }
    installed(install)
        .ok_or_else(|| Error::Archive("The renderer did not install correctly.".to_owned()))
}

/// Whether another mod's `dinput8.dll` is where the renderer's would go.
pub fn is_blocked(install: &Install) -> bool {
    install.root.join(LOADER).exists() && !chosen(install)
}

/// Has the game draw with the renderer from its next start on.
pub fn choose(install: &Install) -> Result<()> {
    let target = install.root.join(LOADER);
    if needs_patch(&package(install)) && csp::installed(install).is_none() {
        return Err(Error::Launch(
            "This build of the Vulkan renderer needs Custom Shaders Patch, which tells it where the cars and the camera are. Install the patch first."
                .to_owned(),
        ));
    }
    if is_blocked(install) {
        return Err(Error::Launch(format!(
            "{} belongs to another mod. Move it away to use the Vulkan renderer.",
            target.display()
        )));
    }
    let hook = install.root.join(HOOK);
    let staging = install.root.join(".muretto-dinput8.dll");
    std::fs::copy(&hook, &staging).map_err(io_err(&hook))?;
    std::fs::rename(&staging, &target).map_err(io_err(&target))
}

/// Goes back to the game's own picture, with the patch if there is one.
pub fn unchoose(install: &Install) -> Result<()> {
    csp::set_loading(install, true)?;
    if chosen(install) {
        let target = install.root.join(LOADER);
        std::fs::remove_file(&target).map_err(io_err(&target))?;
    }
    Ok(())
}

pub fn remove(install: &Install) -> Result<()> {
    unchoose(install)?;
    uninstall(&install.root, ID).map(|_| ())
}

/// What the renderer has to be told for the session in `race.ini`: nothing
/// unless it is chosen. Without this it only watches, and the game keeps its
/// own picture.
pub(crate) fn environment(install: &Install) -> Vec<(&'static str, OsString)> {
    if !chosen(install) {
        return Vec::new();
    }
    let race = std::fs::read(install.cfg_dir().join("race.ini"))
        .map(|bytes| Ini::parse(&lenient::decode(&bytes)))
        .unwrap_or_default();
    let race = |key| race.get("RACE", key).unwrap_or_default();
    // A server's track can come with a prefix for the patch, as in
    // "csp/2651/../spa".
    let track = race("TRACK").rsplit('/').next().unwrap_or_default();
    let path = |path: &Path| windows_path(install, path);
    let mut variables = vec![
        ("ACVK_HOOK_SHOW", "scene".into()),
        ("ACVK_TRACK", path(&install.tracks_dir().join(track))),
        ("ACVK_LAYOUT", race("CONFIG_TRACK").into()),
        ("ACVK_CAR", path(&install.cars_dir().join(race("MODEL")))),
        ("ACVK_SKIN", race("SKIN").into()),
        ("ACVK_ASSETS", assets(install)),
        (
            "ACVK_HOOK_LOG",
            path(&install.logs_dir().join("acvk-hook.log")),
        ),
    ];
    // Light baked per track, which takes a while: kept outside the prefix.
    if let Some(cache) = Lights::default_path()
        && std::fs::create_dir_all(&cache).is_ok()
    {
        variables.push(("ACVK_CACHE", path(&cache)));
    }
    variables
}

/// `path` as the game sees it. Proton shows the whole file system as `Z:`.
pub(crate) fn windows_path(install: &Install, path: &Path) -> OsString {
    match install.runtime {
        Runtime::Native => path.into(),
        Runtime::Proton { .. } => format!("Z:{}", path.to_string_lossy().replace('/', "\\")).into(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{temp_dir, zip_of};
    use super::*;

    fn game(name: &str) -> (std::path::PathBuf, Install) {
        let dir = temp_dir(name);
        let install = Install::at(dir.join("steamapps/common/assettocorsa"), None);
        std::fs::create_dir_all(&install.root).unwrap();
        (dir, install)
    }

    fn with_patch(install: &Install) {
        std::fs::create_dir_all(install.root.join("extension")).unwrap();
        std::fs::write(install.root.join("dwrite.dll"), "loader").unwrap();
    }

    fn build(path: &Path, version: &str, interface: u32, hook: &str) {
        let package =
            format!(r#"{{"interface": {interface}, "version": "{version}", "commit": "abc"}}"#);
        build_with(path, &package, hook);
    }

    fn build_with(path: &Path, package: &str, hook: &str) {
        zip_of(
            path,
            &[
                (HOOK, hook),
                (PACKAGE, package),
                ("acvk/assets/bark.dds", "bark"),
                ("apps/lua/AcvkState/AcvkState.lua", "script"),
                ("README.md", "not for the game folder"),
            ],
        );
    }

    #[test]
    fn releases_for_the_game_folder_are_listed_newest_first() {
        let text = r#"[
          {"tag_name": "v0.1.0-pre.1", "draft": false, "published_at": "2026-12-27T11:30:00Z",
           "assets": [{"name": "acvk-windows-x64.zip", "size": 1, "browser_download_url": "b"}]},
          {"tag_name": "v0.1.0-pre.2", "draft": false, "prerelease": true, "published_at": "2026-12-27T15:00:00Z",
           "assets": [
             {"name": "SHA256SUMS", "size": 1, "browser_download_url": "b"},
             {"name": "acvk-assettocorsa.zip", "size": 20, "digest": "sha256:AB01", "browser_download_url": "web2"}]},
          {"tag_name": "v0.1.0-pre.10", "draft": false, "published_at": "2026-12-28T09:00:00Z",
           "assets": [{"name": "acvk-assettocorsa.zip", "size": 30, "digest": null, "browser_download_url": "web10"}]},
          {"tag_name": "v9", "draft": true, "published_at": null,
           "assets": [{"name": "acvk-assettocorsa.zip", "size": 30, "browser_download_url": "y"}]}
        ]"#;
        let releases = parse_releases(text).unwrap();
        let versions: Vec<_> = releases.iter().map(|r| r.version.as_str()).collect();
        assert_eq!(versions, ["v0.1.0-pre.10", "v0.1.0-pre.2"]);
        assert_eq!(
            releases[1],
            Release {
                version: "v0.1.0-pre.2".to_owned(),
                published: "2026-12-27".to_owned(),
                size_bytes: Some(20),
                sha256: Some("ab01".to_owned()),
                url: "web2".to_owned(),
            }
        );
        assert!(parse_releases("<html>").is_err());
    }

    #[test]
    fn the_first_build_is_chosen_and_updates_keep_the_choice() {
        let (dir, install) = game("vk-choice");
        with_patch(&install);
        let archive = dir.join("build.zip");
        let loader = install.root.join(LOADER);
        let put = |version: &str| {
            build(&archive, version, 1, &format!("MZ acvk-hook {version}"));
            install_from_file(&install, &archive, &Progress::new()).unwrap()
        };
        let state = |version: &str, chosen| Installed {
            version: version.to_owned(),
            chosen,
            needs_patch: true,
            online: false,
            night: false,
            bakes: false,
        };

        assert_eq!(put("v1"), state("v1", true));
        assert_eq!(std::fs::read(&loader).unwrap(), b"MZ acvk-hook v1");
        assert!(!install.root.join("README.md").exists());
        // The copy the game loads is updated as well.
        assert_eq!(put("v2"), state("v2", true));
        assert_eq!(std::fs::read(&loader).unwrap(), b"MZ acvk-hook v2");

        unchoose(&install).unwrap();
        assert!(!loader.exists());
        assert_eq!(put("v3"), state("v3", false));
        choose(&install).unwrap();
        assert_eq!(installed(&install), Some(state("v3", true)));

        remove(&install).unwrap();
        assert_eq!(installed(&install), None);
        assert!(!loader.exists() && !install.root.join("acvk").exists());
        assert!(!install.root.join("apps").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn it_is_not_chosen_without_the_patch_or_over_another_mod() {
        let (dir, install) = game("vk-needs");
        let archive = dir.join("build.zip");
        build(&archive, "v1", 1, "MZ acvk-hook");
        let first = install_from_file(&install, &archive, &Progress::new()).unwrap();
        assert!(!first.chosen);
        assert!(matches!(choose(&install), Err(Error::Launch(m)) if m.contains("needs Custom")));
        assert_eq!(draws(&install, false), Draws::Game);

        with_patch(&install);
        let loader = install.root.join(LOADER);
        std::fs::write(&loader, "MZ another mod").unwrap();
        assert!(matches!(choose(&install), Err(Error::Launch(m)) if m.contains("another mod")));
        remove(&install).unwrap();
        assert_eq!(std::fs::read(&loader).unwrap(), b"MZ another mod");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_build_that_does_without_the_patch_takes_its_place() {
        let (dir, mut install) = game("vk-alone");
        // As on Windows, where the patch's loader has to go.
        install.runtime = Runtime::Native;
        let archive = dir.join("build.zip");
        let package = r#"{"interface": 1, "version": "v2", "needs_csp": false}"#;
        build_with(&archive, package, "MZ acvk-hook");
        let first = install_from_file(&install, &archive, &Progress::new()).unwrap();
        assert!(first.chosen && !first.needs_patch);
        assert_eq!(draws(&install, false), Draws::Vulkan);
        assert!(!first.online && !first.night && !has_night(&install));
        assert_eq!(draws(&install, true), Draws::Game);

        let package = r#"{"interface": 1, "version": "v3", "needs_csp": false, "online": true, "night": true}"#;
        build_with(&archive, package, "MZ acvk-hook");
        let next = install_from_file(&install, &archive, &Progress::new()).unwrap();
        assert!(next.online && next.night && has_night(&install));
        assert_eq!(draws(&install, true), Draws::Vulkan);

        with_patch(&install);
        csp::set_loading(&install, false).unwrap();
        assert!(!install.root.join("dwrite.dll").exists());
        unchoose(&install).unwrap();
        assert!(!has_night(&install));
        assert!(install.root.join("dwrite.dll").exists());
        assert_eq!(draws(&install, false), Draws::Game);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn other_archives_and_newer_interfaces_change_nothing() {
        let (dir, install) = game("vk-wrong");
        with_patch(&install);
        let archive = dir.join("build.zip");
        let refused = |reason: &str| {
            let result = install_from_file(&install, &archive, &Progress::new());
            assert!(
                matches!(&result, Err(Error::Archive(m)) if m.contains(reason)),
                "{result:?}"
            );
            assert!(!install.root.join("acvk").exists() && !install.root.join(LOADER).exists());
        };
        build(&archive, "v9", 2, "MZ acvk-hook");
        refused("another version of Muretto");
        build(&archive, "v1", 1, "MZ something else");
        refused("not the Vulkan renderer's");
        zip_of(&archive, &[("acvk/readme.txt", "x")]);
        refused("not a build");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_download_is_not_installed() {
        struct Damaged;
        impl Source for Damaged {
            fn releases(&self) -> Result<Vec<Release>> {
                Ok(Vec::new())
            }
            fn fetch(&self, _: &Release, to: &Path, _: &Progress) -> Result<()> {
                std::fs::create_dir_all(to.parent().unwrap()).unwrap();
                build(to, "v1", 1, "MZ acvk-hook");
                Ok(())
            }
        }
        let (dir, install) = game("vk-damaged");
        let release = Release {
            version: "v1".to_owned(),
            published: String::new(),
            size_bytes: None,
            sha256: Some("00".to_owned()),
            url: String::new(),
        };
        let result = super::install(&install, &Damaged, &release, &Progress::new());
        assert!(matches!(result, Err(Error::Archive(m)) if m.contains("checksum")));
        assert_eq!(installed(&install), None);
        assert!(!install.root.join(".muretto/downloads").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn the_renderer_is_told_the_session_only_when_chosen() {
        let (dir, install) = game("vk-env");
        std::fs::create_dir_all(install.cfg_dir()).unwrap();
        std::fs::write(
            install.cfg_dir().join("race.ini"),
            "[RACE]\r\nTRACK=csp/2651/../park\r\nCONFIG_TRACK=long\r\nMODEL=alpha\r\nSKIN=00 red\r\n",
        )
        .unwrap();
        assert!(environment(&install).is_empty());

        std::fs::write(install.root.join(LOADER), "MZ acvk-hook").unwrap();
        let variables = environment(&install);
        let get = |name: &str| {
            let (_, value) = variables.iter().find(|(n, _)| *n == name).unwrap();
            value.to_str().unwrap().to_owned()
        };
        let root = format!("Z:{}", install.root.display()).replace('/', "\\");
        assert_eq!(get("ACVK_HOOK_SHOW"), "scene");
        assert_eq!(get("ACVK_TRACK"), format!("{root}\\content\\tracks\\park"));
        assert_eq!(get("ACVK_LAYOUT"), "long");
        assert_eq!(get("ACVK_CAR"), format!("{root}\\content\\cars\\alpha"));
        assert_eq!(get("ACVK_SKIN"), "00 red");
        assert_eq!(get("ACVK_ASSETS"), format!("{root}\\acvk\\assets"));
        assert!(get("ACVK_HOOK_LOG").ends_with("\\Assetto Corsa\\logs\\acvk-hook.log"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
