//! Starting the game: write the session where the game looks for it, then run
//! the simulator executable directly, skipping the stock launcher.

use std::{
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    time::SystemTime,
};

use crate::{
    Error, Install, Library, Result, SessionConfig, awake, input,
    install::{Runtime, STEAM_APP_ID},
    io_err,
    packages::{
        csp,
        vk_renderer::{self, Draws},
    },
    session::hours,
    settings::binding,
};

/// Writes `race.ini` and `assists.ini` for `config` into the game's settings
/// folder, creating the folder from the game's defaults if the game has never
/// been started.
pub fn write_session(install: &Install, library: &Library, config: &SessionConfig) -> Result<()> {
    prepare(install, vk_renderer::draws(install, false))?;
    let cfg = install.cfg_dir();
    let mut config = config.clone();
    let (first, last) = hours(vk_renderer::has_night(install));
    config.time_seconds = config.time_seconds.clamp(first, last);
    write(&cfg.join("race.ini"), &config.race_ini(library).to_string())?;
    write(
        &cfg.join("assists.ini"),
        &config.assists.to_ini().to_string(),
    )
}

/// Readies the user's folder for a start, as the stock launcher would: the
/// default settings, the logs folder, and under Proton what the patch needs.
fn prepare(install: &Install, draws: Draws) -> Result<()> {
    seed_defaults(&install.root.join("cfg"), &install.cfg_dir())?;
    // Without it the game keeps no log, and the patch's crash reporter
    // crashes while writing its report, so a failed start leaves no trace.
    let logs = install.logs_dir();
    std::fs::create_dir_all(&logs).map_err(io_err(&logs))?;
    if matches!(install.runtime, Runtime::Proton { .. })
        && install.root.join("dwrite.dll").is_file()
        && draws != Draws::Vulkan
    {
        csp::provide_fonts(install)?;
    }
    Ok(())
}

/// The stock launcher copies the default settings into the user's folder on
/// first start. The simulator will not run without them, so do the same for
/// any that are missing; existing files are never touched.
pub(crate) fn seed_defaults(defaults: &Path, cfg: &Path) -> Result<()> {
    std::fs::create_dir_all(cfg).map_err(io_err(cfg))?;
    let Ok(entries) = std::fs::read_dir(defaults) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let source = entry.path();
        let target = cfg.join(entry.file_name());
        if source.is_file() && !target.exists() {
            std::fs::copy(&source, &target).map_err(io_err(&target))?;
        }
    }
    Ok(())
}

pub(crate) fn write(path: &Path, contents: &str) -> Result<()> {
    // The game expects Windows line endings in files it later rewrites.
    std::fs::write(path, contents.replace('\n', "\r\n")).map_err(io_err(path))
}

/// The command that starts the simulator with whatever session is currently
/// written. Steam must be running: the game checks ownership through it.
fn command(install: &Install, draws: Draws) -> Result<Command> {
    let executable = install.executable();
    if !executable.is_file() {
        return Err(Error::Launch(format!(
            "{} is missing. Verify the game files in Steam.",
            executable.display()
        )));
    }
    let mut command = match &install.runtime {
        Runtime::Native => Command::new(&executable),
        Runtime::Proton { .. } => {
            let mut command = proton(install, "run")?;
            command.arg(&executable);
            let existing = std::env::var("WINEDLLOVERRIDES").ok();
            if let Some(overrides) = dll_overrides(install, draws, existing) {
                command.env("WINEDLLOVERRIDES", overrides);
            }
            command
        }
    };
    command
        .current_dir(&install.root)
        .env("SteamAppId", STEAM_APP_ID.to_string())
        .env("SteamGameId", STEAM_APP_ID.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if draws != Draws::Game {
        for (name, value) in vk_renderer::environment(install) {
            // What the player set for trying things out counts.
            if std::env::var_os(name).is_none() {
                command.env(name, value);
            }
        }
    }
    Ok(command)
}

/// The game's Proton with its prefix, about to do `verb` with the program
/// named by the next argument.
pub(crate) fn proton(install: &Install, verb: &str) -> Result<Command> {
    let Runtime::Proton {
        steam_root,
        compat_data,
        proton: Some(proton),
    } = &install.runtime
    else {
        return Err(Error::Launch(
            "The game has no Proton prefix yet. Start Assetto Corsa once from Steam, close it, then try again."
                .to_owned(),
        ));
    };
    let mut command = Command::new(proton.join("proton"));
    command
        .arg(verb)
        .env("STEAM_COMPAT_DATA_PATH", compat_data)
        .env("STEAM_COMPAT_CLIENT_INSTALL_PATH", steam_root)
        .env("SteamAppId", STEAM_APP_ID.to_string())
        .env("SteamGameId", STEAM_APP_ID.to_string());
    Ok(command)
}

/// Refuses to start under Proton while Steam is known not to be running.
fn require_steam(install: &Install) -> Result<()> {
    if matches!(install.runtime, Runtime::Proton { .. }) && steam_stopped() {
        return Err(Error::Launch(
            "Steam is not running. Start Steam, then try again.".to_owned(),
        ));
    }
    Ok(())
}

/// Whether Steam is known not to be running. Started without it, the game
/// has Steam start from inside Proton, and Proton then waits on that Steam
/// instead of the game: the start never seems to end.
fn steam_stopped() -> bool {
    let Some(home) = dirs::home_dir() else {
        return false;
    };
    let pid_files = [
        home.join(".steam/steam.pid"),
        home.join(".var/app/com.valvesoftware.Steam/.steam/steam.pid"),
    ];
    let pids: Vec<String> = pid_files
        .iter()
        .filter_map(|file| std::fs::read_to_string(file).ok())
        .map(|pid| pid.trim().to_owned())
        .filter(|pid| !pid.is_empty())
        .collect();
    // No record at all: the client may live somewhere unusual; let it be.
    !pids.is_empty() && !pids.iter().any(|pid| steam_process(pid))
}

/// Whether `pid` is a live Steam client process.
fn steam_process(pid: &str) -> bool {
    std::fs::read(format!("/proc/{pid}/cmdline"))
        .is_ok_and(|cmdline| cmdline.windows(5).any(|w| w.eq_ignore_ascii_case(b"steam")))
}

/// Wine prefers its own DLLs to ones beside the executable. Custom Shaders
/// Patch loads as the game's `dwrite.dll` and compiles shaders with
/// `d3dcompiler_47.dll`, and Muretto's fix for it under
/// Proton is a `dbghelp.dll` there too (see [`csp::apply_proton_fix`]): tell
/// Wine to use the game's copies, keeping any overrides the player already set.
fn dll_overrides(install: &Install, draws: Draws, existing: Option<String>) -> Option<String> {
    let with_ours = |ours: Vec<&str>| {
        let ours = ours.join(";");
        match existing.filter(|value| !value.is_empty()) {
            Some(existing) => format!("{existing};{ours}"),
            None => ours,
        }
    };
    if draws == Draws::Vulkan {
        // Either the patch or the renderer: what serves the patch stays out.
        return Some(with_ours(vec!["dwrite=b", "dinput8=n,b"]));
    }
    let mut ours = Vec::new();
    if install.root.join("dwrite.dll").is_file() {
        ours.push("dwrite=n,b");
    }
    // Wine's own shader compiler fails on the patch's includes, which leaves
    // Weather FX's linear colour space without its final pass: an almost
    // black picture. Microsoft's compiler beside the game avoids that.
    if install.root.join("d3dcompiler_47.dll").is_file() {
        ours.push("d3dcompiler_47=n,b");
    }
    let shim = std::fs::read(install.root.join(csp::SHIM_FILE)).ok();
    if shim.is_some_and(|bytes| csp::is_shim(&bytes)) {
        ours.push("dbghelp=n,b");
    }
    if draws == Draws::VulkanOverPatch {
        ours.push("dinput8=n,b");
    } else if vk_renderer::chosen(install) {
        // Chosen, but not for this session.
        ours.push("dinput8=b");
    }
    (!ours.is_empty()).then(|| with_ours(ours))
}

/// Writes the `race.ini` of an [`online::Join`](crate::online::Join) and
/// starts the game, which connects to the server instead of starting a
/// session of its own.
pub fn join(
    install: &Install,
    race_ini: &crate::ini::Ini,
    input: &dyn input::Source,
) -> Result<Child> {
    require_steam(install)?;
    let track = race_ini.get("RACE", "TRACK").unwrap_or_default();
    let draws = vk_renderer::draws(install, true);
    if track.starts_with("csp/") && draws == Draws::Vulkan {
        return Err(Error::Launch(
            "This server needs Custom Shaders Patch, which does not run with the Vulkan renderer. Choose Assetto Corsa under Settings › Vulkan renderer to join."
                .to_owned(),
        ));
    }
    prepare(install, draws)?;
    let cfg = install.cfg_dir();
    write(&cfg.join("race.ini"), &race_ini.to_string())?;
    run(install, draws, input)
}

/// Writes the session and starts the game.
pub fn start(
    install: &Install,
    library: &Library,
    config: &SessionConfig,
    input: &dyn input::Source,
) -> Result<Child> {
    require_steam(install)?;
    write_session(install, library, config)?;
    run(install, vk_renderer::draws(install, false), input)
}

/// Starts the game with what is written, and keeps the screen on while it
/// runs. Takes a second or so when a wheel has to be found first.
fn run(install: &Install, draws: Draws, input: &dyn input::Source) -> Result<Child> {
    csp::set_loading(install, draws != Draws::Vulkan)?;
    let mut command = command(install, draws)?;
    // Not knowing what is plugged in is no reason not to drive: the
    // bindings are then left as they were.
    let _ = binding::follow_devices(install, input);
    let child = command
        .spawn()
        .map_err(|e| Error::Launch(format!("Could not start the game: {e}")))?;
    awake::while_running(child.id());
    Ok(child)
}

/// How a game started at `started` ended: an error when it crashed or
/// stopped with a failure, saying where to look.
pub fn outcome(install: &Install, started: SystemTime, status: ExitStatus) -> Result<()> {
    let logs = install.logs_dir();
    let crash_report = std::fs::read_dir(&logs)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("crash_")
                && name.ends_with(".report")
                && entry
                    .metadata()
                    .and_then(|meta| meta.modified())
                    .is_ok_and(|modified| modified >= started)
        });
    if crash_report {
        return Err(Error::Launch(format!(
            "The game crashed. Custom Shaders Patch left a crash report in {}.",
            logs.display()
        )));
    }
    if status.success() {
        return Ok(());
    }
    let code = status
        .code()
        .map_or_else(|| "a signal".to_owned(), |code| format!("code {code}"));
    Err(Error::Launch(format!(
        "The game stopped unexpectedly ({code}). Its log is in {}.",
        logs.display()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("muretto-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_settings_are_seeded_and_existing_ones_kept() {
        let dir = temp_dir("seed");
        let defaults = dir.join("defaults");
        let cfg = dir.join("docs/cfg");
        std::fs::create_dir_all(&defaults).unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(defaults.join("video.ini"), "default").unwrap();
        std::fs::write(defaults.join("controls.ini"), "default").unwrap();
        std::fs::write(cfg.join("controls.ini"), "mine").unwrap();

        seed_defaults(&defaults, &cfg).unwrap();

        assert_eq!(
            std::fs::read_to_string(cfg.join("video.ini")).unwrap(),
            "default"
        );
        assert_eq!(
            std::fs::read_to_string(cfg.join("controls.ini")).unwrap(),
            "mine"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn proton_command_runs_the_simulator_inside_the_prefix() {
        let dir = temp_dir("command");
        let root = dir.join("steamapps/common/assettocorsa");
        let proton = dir.join("proton-build");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("acs.exe"), "").unwrap();
        let mut install = Install::at(root.clone(), Some(dir.join("steam")));

        // No prefix yet: explain instead of failing obscurely.
        assert!(
            matches!(command(&install, Draws::Game), Err(Error::Launch(m)) if m.contains("Proton prefix"))
        );

        if let Runtime::Proton { proton: slot, .. } = &mut install.runtime {
            *slot = Some(proton.clone());
        }
        let command = command(&install, Draws::Game).unwrap();
        assert_eq!(command.get_program(), proton.join("proton"));
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, ["run".as_ref(), root.join("acs.exe").as_os_str()]);
        assert_eq!(command.get_current_dir(), Some(root.as_path()));
        let env: Vec<_> = command.get_envs().map(|(k, _)| k.to_owned()).collect();
        assert!(env.contains(&"STEAM_COMPAT_DATA_PATH".into()));
        assert!(env.contains(&"SteamAppId".into()));
        assert!(
            !env.contains(&"WINEDLLOVERRIDES".into()),
            "no patch, no override"
        );

        // With the patch's loader in the game folder, Wine is told to use it.
        std::fs::write(root.join("dwrite.dll"), "").unwrap();
        assert_eq!(
            dll_overrides(&install, vk_renderer::draws(&install, false), None).as_deref(),
            Some("dwrite=n,b")
        );
        assert_eq!(
            dll_overrides(
                &install,
                vk_renderer::draws(&install, false),
                Some("dxgi=b".to_owned())
            )
            .as_deref(),
            Some("dxgi=b;dwrite=n,b")
        );

        // A dbghelp.dll of unknown origin is left to Wine's judgement; the
        // Proton fix is preferred to Wine's own.
        std::fs::write(root.join("dbghelp.dll"), "MZ other").unwrap();
        assert_eq!(
            dll_overrides(&install, vk_renderer::draws(&install, false), None).as_deref(),
            Some("dwrite=n,b")
        );
        std::fs::remove_file(root.join("dbghelp.dll")).unwrap();
        csp::apply_shim(&install).unwrap();
        assert_eq!(
            dll_overrides(&install, vk_renderer::draws(&install, false), None).as_deref(),
            Some("dwrite=n,b;dbghelp=n,b")
        );
        std::fs::write(root.join("d3dcompiler_47.dll"), "MZ").unwrap();
        assert_eq!(
            dll_overrides(&install, vk_renderer::draws(&install, false), None).as_deref(),
            Some("dwrite=n,b;d3dcompiler_47=n,b;dbghelp=n,b")
        );

        // The Vulkan renderer loads as the game's dinput8.dll; another mod's
        // is not Muretto's to switch on.
        std::fs::write(root.join("dinput8.dll"), "MZ other").unwrap();
        let overrides = dll_overrides(&install, vk_renderer::draws(&install, false), None).unwrap();
        assert!(!overrides.contains("dinput8"));
        std::fs::write(root.join("dinput8.dll"), "MZ acvk-hook").unwrap();
        let overrides = dll_overrides(&install, vk_renderer::draws(&install, false), None).unwrap();
        assert!(overrides.ends_with(";dinput8=n,b"));
        let command = super::command(&install, vk_renderer::draws(&install, false)).unwrap();
        assert!(command.get_envs().any(|(k, _)| k == "ACVK_TRACK"));

        // A build that does without the patch keeps the patch out.
        std::fs::create_dir_all(root.join("acvk")).unwrap();
        std::fs::write(root.join("acvk/package.json"), r#"{"needs_csp": false}"#).unwrap();
        assert_eq!(
            dll_overrides(&install, vk_renderer::draws(&install, false), None).as_deref(),
            Some("dwrite=b;dinput8=n,b")
        );

        // On a server the game draws, with the patch: the renderer does not
        // see the other drivers there.
        let online = vk_renderer::draws(&install, true);
        assert_eq!(online, Draws::Game);
        assert_eq!(
            dll_overrides(&install, online, None).as_deref(),
            Some("dwrite=n,b;d3dcompiler_47=n,b;dbghelp=n,b;dinput8=b")
        );
        let command = super::command(&install, online).unwrap();
        assert!(!command.get_envs().any(|(k, _)| k == "ACVK_HOOK_SHOW"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn a_start_under_proton_gives_the_patch_its_fonts_and_a_logs_folder() {
        let dir = temp_dir("prepare");
        let root = dir.join("steamapps/common/assettocorsa");
        let fonts = root.join("content/fonts");
        std::fs::create_dir_all(&fonts).unwrap();
        std::fs::write(fonts.join("segoeui.ttf"), "regular").unwrap();
        std::fs::write(fonts.join("segoeuii.ttf"), "italic").unwrap();
        let install = Install::at(root.clone(), Some(dir.join("steam")));

        // No patch: the game folder is left as it is.
        prepare(&install, Draws::Game).unwrap();
        assert!(install.logs_dir().is_dir());
        assert!(!fonts.join("system").exists());

        std::fs::write(root.join("dwrite.dll"), "").unwrap();
        std::fs::create_dir_all(fonts.join("system")).unwrap();
        std::fs::write(fonts.join("system/verdana.ttf"), "the player's").unwrap();
        prepare(&install, Draws::Game).unwrap();
        let read = |name: &str| std::fs::read_to_string(fonts.join("system").join(name)).unwrap();
        assert_eq!(read("segoeui.ttf"), "regular");
        assert_eq!(read("verdana.ttf"), "the player's");
        assert_eq!(read("verdanai.ttf"), "italic");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Two devices, in the order a test wants them found.
    #[cfg(target_os = "linux")]
    struct PluggedIn;

    #[cfg(target_os = "linux")]
    impl input::Source for PluggedIn {
        fn watch(&self, _: &Install) -> Result<input::Monitor> {
            let device = |index, name: &str| input::Device {
                index,
                product: String::new(),
                instance: String::new(),
                name: name.to_owned(),
            };
            let (sender, events) = std::sync::mpsc::channel();
            sender
                .send(input::Event::Devices(vec![
                    device(0, "Pad"),
                    device(1, "Wheel"),
                ]))
                .unwrap();
            Ok(input::Monitor::new(events, sender))
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn bindings_fit_the_devices_by_the_time_the_game_starts() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = temp_dir("run");
        let root = dir.join("steamapps/common/assettocorsa");
        let proton = dir.join("proton-build");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&proton).unwrap();
        std::fs::write(root.join("acs.exe"), "").unwrap();
        let mut install = Install::at(root, Some(dir.join("steam")));
        if let Runtime::Proton { proton: slot, .. } = &mut install.runtime {
            *slot = Some(proton.clone());
        }
        let controls = install.cfg_dir().join("controls.ini");
        std::fs::create_dir_all(install.cfg_dir()).unwrap();
        // Stands in for the game: keeps the controls it was started with.
        let seen = dir.join("seen.ini");
        let script = format!(
            "#!/bin/sh\ncp '{}' '{}'\n",
            controls.display(),
            seen.display()
        );
        std::fs::write(proton.join("proton"), script).unwrap();
        std::fs::set_permissions(
            proton.join("proton"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();

        let play = |method: &str| {
            let bound = format!(
                "[HEADER]\nINPUT_METHOD={method}\n[CONTROLLERS]\nCON0=Wheel\n[STEER]\nJOY=0\n"
            );
            std::fs::write(&controls, bound).unwrap();
            run(&install, Draws::Game, &PluggedIn)
                .unwrap()
                .wait()
                .unwrap();
            crate::ini::Ini::parse(&std::fs::read_to_string(&seen).unwrap())
        };
        assert_eq!(play("WHEEL").get("STEER", "JOY"), Some("1"));
        // Who drives with something else is left alone.
        assert_eq!(play("X360").get("STEER", "JOY"), Some("0"));
        awake::outlast_games();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_crash_report_written_since_the_start_means_the_game_crashed() {
        use std::os::unix::process::ExitStatusExt;
        let dir = temp_dir("outcome");
        let install = Install::at(dir.join("steamapps/common/assettocorsa"), None);
        let logs = install.logs_dir();
        std::fs::create_dir_all(&logs).unwrap();
        let clean = ExitStatus::from_raw(0);
        let failed = ExitStatus::from_raw(5 << 8);

        std::fs::write(logs.join("crash_old.report"), "").unwrap();
        let started = SystemTime::now() + std::time::Duration::from_secs(1);
        assert!(outcome(&install, started, clean).is_ok());
        assert!(
            matches!(outcome(&install, started, failed), Err(Error::Launch(m)) if m.contains("code 5"))
        );

        let started = SystemTime::now() - std::time::Duration::from_secs(1);
        assert!(
            matches!(outcome(&install, started, clean), Err(Error::Launch(m)) if m.contains("crash report"))
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
