# Muretto

A launcher and content manager for Assetto Corsa, for Linux and Windows.
Written in Rust on [GPUI](https://gpui.rs) through [GPUI Kit](https://gpui-kit.com).

![Quick drive: car, track, session, conditions and assists on one page](docs/screenshots/drive.png)

| | |
| --- | --- |
| ![Choosing a car from the installed content](docs/screenshots/cars.png) | ![The online server list with filters, pings and missing content](docs/screenshots/online.png) |
| ![Settings: Weather FX styles for Custom Shaders Patch](docs/screenshots/settings.png) | |

## Install

Download the binary for your system from
[muretto.8-prime.dev](https://muretto.8-prime.dev) or the
[releases](https://github.com/8-prime/Muretto/releases) and run it:
`muretto-windows-x86_64.exe` on Windows, `muretto-linux-x86_64` on Linux
after `chmod +x muretto-linux-x86_64`. It is a single file with nothing to
install. Muretto finds the game through Steam; on Linux it runs the game
with Proton.

On Arch Linux and its derivatives, install the
[`muretto-bin`](https://aur.archlinux.org/packages/muretto-bin) package from
the AUR:

```sh
paru -S muretto-bin   # or yay -S muretto-bin
```

The interface follows `docs/design/AC Launcher — UI Design.pdf`.

## Layout

| Path | What it is |
| --- | --- |
| `crates/core` | Everything about the game that is not interface: finding the install, reading cars, tracks and weather, writing `race.ini`, starting the simulator, and installing packages such as Custom Shaders Patch. No UI dependencies; compiles in seconds. |
| `crates/dbghelp-shim` | The Proton fix for Custom Shaders Patch: a `dbghelp.dll` that adds the `acs.pdb` symbols Wine's dbghelp leaves out. Built for Windows and checked in at `crates/core/assets/dbghelp.dll`; after changing it, run `cargo make shim` (needs the `x86_64-pc-windows-gnu` target and mingw-w64). |
| `crates/input-probe` | Reads wheels and pedals the way the game does, through DirectInput. On Linux Muretto runs it in the game's Proton prefix, because only there do devices and axes have the numbers the game uses. Built for Windows and checked in at `crates/core/assets/input-probe.exe`; after changing it, run `cargo make probe` (needs the same tools as the shim). |
| `crates/group-protocol` | What Muretto and the group server say to each other, and how the server keeps its rooms. |
| `crates/group-server` | The server friends' groups meet on (see [Groups](#groups)). Not part of the app build. |
| `crates/host-protocol` | What Muretto and the host agent say to each other: server presets and the content a server needs. |
| `crates/host-agent` | Runs AssettoServer for Muretto (see [Hosting](#hosting)). Not part of the app build. |
| `crates/app` | The window. `theme.rs` holds colours and type, `cli.rs` the commands, `ui/` the controls, `shell.rs` the frame, `screens/` one file per screen. |

## Running

Common tasks run through [cargo-make](https://github.com/sagiegurari/cargo-make)
(`cargo install cargo-make`); `cargo make --list-all-steps` lists them all.

```sh
cargo make run      # the app
cargo make test     # core logic and simulated-input UI tests
cargo make check    # formatting, clippy, tests and the shim and probe checks: run before committing
cargo make scan     # print what was found on this machine
```

The game is located through Steam's library folders. Set `MURETTO_AC_ROOT`
to the game folder to override that.

To compare the interface with the design without opening a window, render it
offscreen to a PNG. Element ids after the path are clicked first:

```sh
cargo make shot drive.png
cargo make shot cars.png change-car
cargo make shot online.png section:2 wait=4000 input-state "type=drift" server:0
```

`wait=<ms>` lets background work such as pings land; `type=<text>` types
into whatever has focus.

## Command line

Without arguments Muretto opens its window. With a command it works in the
terminal instead:

```sh
muretto drive hotlap --car ks_porsche_911_gt3_r_2016 --track spa
muretto drive race --car "458 gt2" --track "brands hatch" --layout gp --laps 5 --opponents 11
muretto cars gt3        # what is installed, with the ids --car takes
muretto tracks
muretto skins "458 gt2"
muretto weather
muretto light nordschleife  # light for the Vulkan renderer
muretto --help          # every command; `muretto drive --help` every option
```

Cars, tracks, skins, layouts and weather go by id, name, or any words that
pick out just one. What `drive` is not told starts as it does in the window.
It stays until the game closes, keeps the screen on meanwhile, and exits
with 1 if the game failed or crashed.

## Wheels

Settings › Controls › *Set up wheel…* asks for one control after the other,
finds what was turned or pressed, measures how far each pedal goes, and
shows it all live before saving. Single axes and buttons are bound from the
same page.

Assetto Corsa knows a device only by its place in DirectInput's list, which
changes with whatever else is plugged in. Before every start Muretto looks
at that list and renumbers the bindings in `controls.ini` to match.

While the game runs, Muretto asks the desktop not to dim or lock the
screen. Closed in the meantime, it stays in the background without a window
until the game ends, because the request ends with it.

## Vulkan renderer

Settings › Vulkan renderer installs
[ac-vk-renderer](https://github.com/8-prime/ac-vk-renderer), which draws the
3D scene in place of the game, and switches between it and the game's own
picture. It is an alternative to Custom Shaders Patch: while it is chosen the
game starts without the patch, which stays installed. On Windows the patch's
`dwrite.dll` waits in `.muretto/parked` meanwhile; under Proton the DLL
overrides leave it out. Builds whose `acvk/package.json` does not say
`"needs_csp": false` are older and still need the patch running, because a
Lua app in it tells them where the cars and the camera are.

When the renderer cannot draw a session, the game keeps its own picture, and
`acvk-hook.log` in `Documents/Assetto Corsa/logs` says why.

Builds come from the repository's GitHub releases, prereleases included: the
asset `acvk-assettocorsa.zip`, laid out like the game folder. *Install from
file…* takes the same archive from disk.

Chosen, the renderer's DLL lies beside `acs.exe` as `dinput8.dll`. Before
every start Muretto tells it the session's track, layout, car and skin
through `ACVK_*` variables (`vk_renderer::environment`). A variable that is
already set is left alone.

On a server the game draws, with the patch, whatever is chosen: the game's
files name only the player's own car there, so the renderer would leave the
other drivers out of the picture. A build that can see them says
`"online": true` in its `acvk/package.json`, and is then used online too.

The game lights the hours from 8:00 to 18:00. A build that has a night says
`"night": true`, and sessions may then start at any time. Such a build reads
the time from `__CM_UNCLAMPED_SUN_ANGLE` in `race.ini`, where joining a server
writes the time that the server reports.

The renderer computes once per track layout how light gets around, which takes
from seconds to minutes. Left to itself it does so at the first start on a
track, while the game shows its own picture. A build that says `"bake": true`
brings a program that does it ahead of time, and Muretto runs that in the
game's prefix: before a drive on a track that has no light yet (*Skip* starts
the game right away), and under Content › Tracks for a layout or for all
tracks. In a terminal it is `muretto light spa` or `muretto light --all`. The
files are in `~/.cache/ac-vk` (Windows: `%LOCALAPPDATA%\ac-vk`), about 30 MB
for each kilometre of track. Only the renderer can tell whether a file still
fits, so Muretto notes beside it for which version of the renderer and of the
track it last said so. While the game runs, the work rests.

## What Muretto writes into the game folder

Installing a package (Custom Shaders Patch, the Vulkan renderer and Pure, under Settings) unpacks it
into `.muretto/staging` inside the game folder, checks it, then moves the
files into place. A receipt of every file is kept in `.muretto/packages`, so
an update clears out what the old version left behind and a removal takes
exactly what was added. Game files a mod overwrites are set aside in
`.muretto/backups` and put back when the mod is removed.

Mods Muretto cannot download itself are described by a recipe in
`crates/core/src/packages/recipes.rs`: where the player gets it, how to
recognise its archive, and what using it means. Getting one opens its page in
the browser and a dialog in Muretto that takes the downloaded zip by drop or
file choice. Add a mod by adding a recipe.

Cars and tracks a server needs are installed from the link the server
gives: straight away when it points at a zip or 7z, through the same
drop-or-choose dialog when it points at a page (Google Drive, Mega,
MediaFire). Every car and track found in the archive or folder goes into
`content/`, each with a receipt; content already there is left alone.

Favourite and recently joined servers are kept outside the game folder, in
`servers.json` in Muretto's settings folder (`~/.config/muretto` on Linux).

## Groups

Online's Friends tab shows which server each friend has open, opens the same
one with a click, and can follow a friend so their choice becomes yours.
Someone starts a group and sends its code (six groups of four letters and
digits); everyone who pastes it is in. Codes are kept in `groups.json` in
Muretto's settings folder, and Muretto rejoins them whenever it starts.

Groups meet on a small server that only relays: the room is a hash of the
code, and each member's state (a random install id, the Steam name, and the
`ip:http-port` of the open server) is sealed with a key derived from the code
(ChaCha20-Poly1305), so the server reads neither. Muretto uses the server
named by `MURETTO_GROUP_SERVER`, else `"server"` in `groups.json`, else
`wss://muretto.8-prime.dev` (`group::DEFAULT_SERVER`).

```sh
cargo run -p muretto-group-server                     # ws://127.0.0.1:3100
docker build -f crates/group-server/Dockerfile -t muretto-group-server .
```

`GROUP_ADDR` sets where it listens and `GROUP_MAX_CONNECTIONS` caps
connections (4096). Run it behind TLS that forwards WebSocket upgrades on
`/v1/` and plain requests everywhere else: opened in a browser, the server
shows a page about Muretto with download links
(`crates/group-server/src/landing.html`). Rooms hold 16 members; a member may send 20 messages in a burst and 5
a second after that.

To be a second member without a second machine, join as a pretend friend;
each line typed is a server to have open:

```sh
cargo run -p muretto-core --example group_friend -- ws://127.0.0.1:3100 <code> Alex 10.0.0.1:8081
```

To try an install against the real download without touching the game:

```sh
cargo run -p muretto-core --example csp -- /tmp/fake-game
```

## Hosting

Players who run their own AssettoServer turn on **Settings › Launcher ›
General › Server hosting**. It is off by default and kept in
`settings.json` in Muretto's settings folder. With it on, a **Host** section
appears: add a host with the agent's address and a token from its
`AGENT_TOKENS`, then look through its presets, write new ones from the
installed cars and tracks, change them and activate one. Hosts and their
tokens are kept in `hosts.json` (readable only by the player on Linux).
When a host lacks a preset's content, activating it uploads the few files
the server reads (`data.acd`, colliders, the track's surfaces and models)
from the game folder first.

The editor covers the name, track, cars and slots, session lengths, time,
weather and password; every other setting a preset holds is kept as it is.

## Releasing

Bump `version` in `Cargo.toml` (it shows under Settings › About and updates),
commit, and push a tag such as `v0.0.2`. The release workflow builds Linux
(on Ubuntu 22.04, so the binary runs on older glibc) and Windows (gpui
compiles its shaders only on a Windows host) and attaches both binaries,
`muretto-linux-x86_64` and `muretto-windows-x86_64.exe`, with their
`SHA256SUMS`, to a draft release. Keep those names: the landing page links
`releases/latest/download/<name>`. Publish the release, then update the AUR package:

```sh
cargo make aur 0.0.2
```

That copies `packaging/aur/muretto-bin/PKGBUILD` into a clone of the AUR
repository under `target/aur`, sets the version, fills in checksums and
`.SRCINFO`, commits and pushes. It needs `pacman-contrib` (for
`updpkgsums`) and an AUR account with your SSH key.

## Fonts and icons

Barlow Condensed, Inter and JetBrains Mono (SIL Open Font License) and a few
Lucide icons (ISC) are compiled in from `crates/app/assets`, with their
licences beside them.

## License

Muretto is under the [MIT License](LICENSE).
