//! The command line, run as the player runs it against a made-up game
//! folder and a script that stands in for Proton.
#![cfg(target_os = "linux")]

use std::{
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::Command,
};

use muretto_core::ini::Ini;

struct Fixture {
    dir: PathBuf,
}

struct Outcome {
    code: Option<i32>,
    out: String,
    err: String,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("muretto-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let fixture = Self { dir };
        for (id, name, owned) in [
            ("alpha_gt3", "Alpha GT3", true),
            ("beta_gt3", "Beta GT3 ", true),
            ("gamma_dlc", "Gamma", false),
        ] {
            let car = format!("content/cars/{id}");
            fixture.write(
                &format!("{car}/ui/ui_car.json"),
                &format!(r#"{{"name": "{name}", "class": "race", "tags": ["gt3"]}}"#),
            );
            fixture.write(&format!("{car}/skins/00_red/ui_skin.json"), "{}");
            fixture.write(&format!("{car}/skins/01_blue/ui_skin.json"), "{}");
            if owned {
                fixture.write(&format!("{car}/data/car.ini"), "");
            }
        }
        for (path, name, boxes) in [
            ("park/ui/long", "Park - Long", 6),
            ("park/ui/short", "Park - Short", 4),
            ("ring/ui", "Ring", 10),
        ] {
            fixture.write(
                &format!("content/tracks/{path}/ui_track.json"),
                &format!(r#"{{"name": "{name}", "pitboxes": "{boxes}"}}"#),
            );
        }
        fixture.write("content/tracks/park/park.kn5", "");
        fixture.write("content/tracks/ring/ring.kn5", "");
        fixture.write(
            "content/weather/1_clear/weather.ini",
            "[LAUNCHER]\nNAME=Clear\n",
        );
        fixture.write(
            "content/weather/2_fog/weather.ini",
            "[LAUNCHER]\nNAME=Fog\n",
        );
        fixture.write("acs.exe", "");

        let proton = fixture.dir.join("proton-build/proton");
        std::fs::create_dir_all(proton.parent().unwrap()).unwrap();
        std::fs::write(
            &proton,
            "#!/bin/sh\n[ \"$1\" = run ] || exit 0\ntouch \"$HOME/started\"\nexit ${GAME_EXIT:-0}\n",
        )
        .unwrap();
        std::fs::set_permissions(&proton, std::fs::Permissions::from_mode(0o755)).unwrap();
        let prefix = fixture.dir.join("steamapps/compatdata/244210");
        std::fs::create_dir_all(&prefix).unwrap();
        std::fs::write(
            prefix.join("config_info"),
            format!("{}/proton-build/files/lib\n", fixture.dir.display()),
        )
        .unwrap();
        fixture
    }

    fn root(&self) -> PathBuf {
        self.dir.join("steamapps/common/assettocorsa")
    }

    fn write(&self, path: &str, contents: &str) {
        let path = self.root().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn run_with(&self, args: &[&str], game_exit: &str) -> Outcome {
        assert!(!args.is_empty(), "no arguments would open the window");
        let output = Command::new(env!("CARGO_BIN_EXE_muretto"))
            .args(args)
            .env("MURETTO_AC_ROOT", self.root())
            .env("HOME", &self.dir)
            .env("GAME_EXIT", game_exit)
            // Tests ask nothing of the desktop they run on.
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_CACHE_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .output()
            .unwrap();
        Outcome {
            code: output.status.code(),
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        }
    }

    fn run(&self, args: &[&str]) -> Outcome {
        self.run_with(args, "0")
    }

    fn started(&self) -> bool {
        self.dir.join("started").exists()
    }

    fn written(&self, file: &str) -> Ini {
        let cfg =
            "steamapps/compatdata/244210/pfx/drive_c/users/steamuser/Documents/Assetto Corsa/cfg";
        let path: &Path = &self.dir.join(cfg).join(file);
        Ini::parse(&std::fs::read_to_string(path).unwrap())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn drive_starts_the_game_in_the_session_asked_for() {
    let game = Fixture::new("drive");
    let run = game.run(&[
        "drive",
        "race",
        "--car",
        "beta",
        "--skin",
        "blue",
        "--track",
        "park",
        "--layout",
        "short",
        "--laps",
        "5",
        "--opponents",
        "2",
        "--time",
        "9:30",
        "--weather",
        "fog",
        "--assists",
        "gamer",
    ]);
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.out.contains("Race · 5 laps · 3 cars"), "{}", run.out);
    assert!(game.started());
    let race = game.written("race.ini");
    for (section, key, value) in [
        ("RACE", "MODEL", "beta_gt3"),
        ("RACE", "SKIN", "01_blue"),
        ("RACE", "TRACK", "park"),
        ("RACE", "CONFIG_TRACK", "short"),
        ("RACE", "RACE_LAPS", "5"),
        ("RACE", "CARS", "3"),
        ("WEATHER", "NAME", "2_fog"),
        ("LIGHTING", "SUN_ANGLE", "-56"),
    ] {
        assert_eq!(race.get(section, key), Some(value), "{key}");
    }
    let assists = game.written("assists.ini");
    assert_eq!(assists.get("ASSISTS", "IDEAL_LINE"), Some("1"));

    // The next start keeps the assists and takes the mode alone.
    assert_eq!(game.run(&["drive", "time-attack"]).code, Some(0));
    let race = game.written("race.ini");
    assert_eq!(race.get("SESSION_0", "TYPE"), Some("5"));
    assert_eq!(race.get("RACE", "CARS"), Some("1"));
    let assists = game.written("assists.ini");
    assert_eq!(assists.get("ASSISTS", "IDEAL_LINE"), Some("1"));
}

#[test]
fn what_cannot_be_done_is_refused_before_the_game_starts() {
    let game = Fixture::new("refuse");
    for (args, reason) in [
        (&["--car", "gt3"][..], "fits more than one car"),
        (&["--car", "gamma"], "no installed car matches"),
        (
            &["--track", "park", "--layout", "gp"],
            "no installed layout",
        ),
        (
            &["--track", "ring", "--opponents", "10"],
            "room for 9 opponents",
        ),
        (&["hotlap", "--laps", "3"], "no meaning in Hotlap"),
        (&["--time", "7:00"], "08:00 to 18:00"),
        (&["--time", "+9:00"], "such as 14:30"),
        (&["dirft"], "drift"),
    ] {
        let run = game.run(&[&["drive"], args].concat());
        assert!(run.code.is_some_and(|code| code != 0), "{args:?}");
        assert!(run.err.contains(reason), "{args:?}: {}", run.err);
    }
    assert!(!game.started());
}

#[test]
fn a_game_that_fails_fails_the_command() {
    let game = Fixture::new("fail");
    let run = game.run_with(&["drive", "practice"], "5");
    assert!(game.started());
    assert_eq!(run.code, Some(1));
    assert!(run.err.contains("code 5"), "{}", run.err);
}

#[test]
fn content_is_listed_with_the_ids_drive_takes() {
    let game = Fixture::new("list");
    // DLC the player does not own cannot be driven, so it is not listed.
    assert_eq!(
        game.run(&["cars"]).out,
        "alpha_gt3  Alpha GT3  GT3\nbeta_gt3   Beta GT3   GT3\n"
    );
    assert_eq!(
        game.run(&["cars", "GT3", "beta"]).out,
        "beta_gt3  Beta GT3  GT3\n"
    );
    assert_eq!(
        game.run(&["tracks"]).out,
        "park  Park  long, short\nring  Ring\n"
    );
    assert!(game.run(&["skins", "alpha"]).out.starts_with("00_red "));
    assert_eq!(game.run(&["weather"]).out, "1_clear  Clear\n2_fog    Fog\n");
}

#[test]
fn help_names_every_command_and_mode() {
    let game = Fixture::new("help");
    let help = game.run(&["--help"]);
    assert_eq!(help.code, Some(0));
    for command in ["drive", "cars", "tracks", "skins", "weather", "light"] {
        assert!(help.out.contains(&format!("\n  {command} ")), "{command}");
    }
    let help = game.run(&["drive", "--help"]).out;
    assert!(help.contains("time-attack") && help.contains("--car"));
}

#[test]
fn light_is_prepared_for_a_layout_or_for_all() {
    let game = Fixture::new("light");
    let refused = game.run(&["light"]);
    assert_eq!(refused.code, Some(1));
    assert!(refused.err.contains("can prepare light"), "{}", refused.err);

    game.write("acvk/acvk_hook.dll", "MZ acvk-hook");
    game.write("acvk/acvk-bake.exe", "MZ");
    let package = r#"{"interface": 1, "version": "v1", "needs_csp": false, "bake": true}"#;
    game.write("acvk/package.json", package);
    let receipt = r#"{"version": "v1", "files": []}"#;
    game.write(".muretto/packages/ac-vk-renderer.json", receipt);
    // Proton gets the program, then its arguments: a flag, the track's
    // folder and the layout. The ring's light fails.
    std::fs::write(
        game.dir.join("proton-build/proton"),
        r#"#!/bin/sh
[ "$1" = runinprefix ] || exit 1
name=$(echo "$4" | tr '\\\\' '\n' | tail -n 1)
[ "$name" = ring ] && { echo "error no room"; exit 1; }
echo "progress 0.500"
printf 12345 > "$HOME/.cache/ac-vk/track-$name-$5.light"
echo ready
"#,
    )
    .unwrap();

    let list =
        |state: &str| format!("park  long   {state}\npark  short  missing\nring  -      missing\n");
    assert_eq!(game.run(&["light"]).out, list("missing"));
    let one = game.run(&["light", "park", "--layout", "long"]);
    assert_eq!(
        (one.code, &*one.out),
        (Some(0), "Park - Long: ready\n"),
        "{}",
        one.err
    );
    assert_eq!(game.run(&["light"]).out, list("ready, 1 MB"));

    let all = game.run(&["light", "--all"]);
    assert_eq!(all.code, Some(1));
    assert_eq!(
        all.out,
        "Park - Long: ready\nPark - Short: ready\nRing: failed\n"
    );
    assert!(all.err.contains("no room"), "{}", all.err);
}
