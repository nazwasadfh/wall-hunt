# wall-hunt

Procedural live wallpapers in an ink-engraving style. A wallpaper is not a
video: it is a small `.lwall` file that describes a scene (shapes, seeds,
timings, how it reacts to the mouse), and wall-hunt draws it in real time on
the GPU. It runs as the desktop wallpaper on Wayland, and it plugs into the
Illogical Impulse (end-4 dots) quickshell desktop like its own video
wallpapers do.

![Eye of YHWH](docs/eye-of-yhwh.jpg)

Status: prototype, used daily on Hyprland.

Contents:

- [Scenes](#scenes)
- [Why not video](#why-not-video)
- [Build and install](#build-and-install)
- [Commands](#commands)
- [Run as the wallpaper](#run-as-the-wallpaper)
- [Default configuration](#default-configuration)
- [Colour accents](#colour-accents)
- [Terminal gaze](#terminal-gaze)
- [Frightened search](#frightened-search)
- [Music beat](#music-beat)
- [Pause over IPC](#pause-over-ipc)
- [Illogical Impulse and quickshell](#illogical-impulse-and-quickshell)
- [Make your own scene](#make-your-own-scene)
- [How it works](#how-it-works)
- [Roadmap](#roadmap)

## Scenes

The scene is in `scenes/`, as an editable TOML source and a packed
`.lwall`.

- **Eye of YHWH** (`eye-of-yhwh`): an engraved eye inside turning rings and
  hoops, in a nest of roots and leafy branches, with an occasional distant
  storm. The eye follows the cursor and blinks. Its pupil widens when the
  cursor is far away and narrows when it comes close. When you work in a
  terminal, the eye reads along: it looks at the
  text cursor, with a wide pupil, and it looks the other way while
  you type a password (see [Terminal gaze](#terminal-gaze)).
  A click sends a shockwave: the eye blinks, its pupil snaps shut, and
  leaves tear off, fall and grow back.

The scene unfolds when it starts: the closed eye grows in and opens, the
rings swing out around it one after another, and the trees grow from their
trunks to their tips. When the wallpaper is stopped or replaced, the scene
folds away in about 1.5 seconds: the trees pull back tips first, the rings
collapse into the eye, and the eye closes and shrinks away.

The bottom centre of the screen, under the eye, is kept almost empty, with
only a few thin twigs, so desktop widgets such as an audio visualiser have a
calm background.

## Why not video

| | MP4 reference (15 s, 1080p) | `.lwall` scene |
| --- | --- | --- |
| Size | 11–14 MB | about 1.3 KB |
| Length | 15–19 s, visible jump on loop | endless, nothing repeats exactly |
| Resolution | fixed 1920x1080 | any size, drawn at native resolution |
| Interaction | none | parallax, the eye watches the cursor, branches bend away from it, a click sends a shockwave |
| Theme | fixed colours | takes accent colours from the desktop theme |
| CPU as wallpaper | video decode | about 3% of one core at 30 fps, 6% at 60 fps, about 0.5% paused (Intel Tiger Lake iGPU) |

## Build and install

Requires Rust (edition 2024) and a GPU with Vulkan, Metal, DX12 or GL. The
wallpaper daemon needs a Wayland compositor with `wlr-layer-shell` (Hyprland,
Sway, river, KDE, and others).

```sh
cargo build --release
install -Dm755 target/release/wall-hunt ~/.local/bin/wall-hunt
```

wall-hunt does not have to be in `PATH`: the Illogical Impulse integration
calls it as `~/.local/bin/wall-hunt`, or as `$WALL_HUNT_BIN` if you set that.

## Commands

```sh
# Draw a scene as the desktop wallpaper (see below), or stop it.
wall-hunt daemon scenes/eye-of-yhwh.lwall
wall-hunt stop

# Open a scene in a window. The scene reloads when you save the file.
wall-hunt preview scenes/eye-of-yhwh.toml

# Compile a TOML source into the binary format, and back.
wall-hunt pack scenes/eye-of-yhwh.toml            # -> scenes/eye-of-yhwh.lwall
wall-hunt unpack scenes/eye-of-yhwh.lwall out.toml

# Show what is inside a file and verify its checksums.
wall-hunt info scenes/eye-of-yhwh.lwall

# Render one frame to PNG without a window (thumbnails, tests).
wall-hunt render scenes/eye-of-yhwh.lwall frame.png --time 8 --size 1920x1080 \
    --mouse -350,150 --click-at 7.9 --accent '#c4a7e7'

# The eye looking at a terminal in the lower right (canvas units), pupil wide.
wall-hunt render scenes/eye-of-yhwh.lwall gaze.png --gaze 800,400

# The eye looking away from a terminal in the lower right, as while you
# type a password there.
wall-hunt render scenes/eye-of-yhwh.lwall away.png --gaze 800,400 --look-away

# The pupil open all the way, as while hashcat runs in a terminal.
wall-hunt render scenes/eye-of-yhwh.lwall crack.png --gaze 800,400 --crack

# The eye searching in fear, as when nothing has focus and the mouse is still.
wall-hunt render scenes/eye-of-yhwh.lwall scared.png --time 4 --scared

# Render a frame of the fold-away animation: start folding at 8 s, show 8.5 s.
wall-hunt render scenes/eye-of-yhwh.lwall fold.png --time 8.5 --close-at 8
```

Commands that take a scene accept either a `.toml` source or a `.lwall`
file; the format is detected from the file's first bytes.

Preview keys:

| Key | Action |
| --- | --- |
| Esc, Q | quit |
| F, F11 | fullscreen |
| R | grow the branches again |
| Space | pause |
| Left click | the scene's click action (a shockwave by default) |

## Run as the wallpaper

```sh
wall-hunt daemon scene.lwall [--layer background|bottom] [--fps N] [--output NAME]...
                             [--ipc SOCKET] [--replace]
                             [--accent HEX[,HEX] | --accent-from-ii] [--accent-strength K]
```

| Option | Meaning |
| --- | --- |
| `--layer` | layer-shell layer: `background` (default) or `bottom`. Use `bottom` when another program draws an opaque wallpaper on the background layer. |
| `--fps N` | frame rate cap; the default comes from the scene (60) |
| `--output NAME` | draw only on these monitors (repeatable), for example `--output eDP-1`; by default every monitor gets the scene |
| `--ipc SOCKET` | create an mpv-style control socket, see [Pause over IPC](#pause-over-ipc) |
| `--replace` | stop a wall-hunt daemon that is already running |
| `--accent`, `--accent-from-ii`, `--accent-strength` | see [Colour accents](#colour-accents) |

How it behaves:

- One layer surface per monitor, anchored to all edges, with no keyboard
  focus and no exclusive zone. Monitors that are plugged in later get the
  scene too.
- Cursor: on Hyprland the position comes from Hyprland's IPC socket
  (`j/cursorpos`), so the eye follows the cursor even over windows.
  Elsewhere it follows the cursor only over bare desktop.
- Terminal: on Hyprland the eye turns to a focused terminal while the mouse
  is still, see [Terminal gaze](#terminal-gaze).
- Nothing focused: on Hyprland, when no window has focus and the mouse is
  still, the eye darts around in fear, see [Frightened search](#frightened-search).
- Music: while music plays, the eye is thrown from side to side on the
  accents of the music, instead of looking around at random, see [Music beat](#music-beat). Needs cava.
- Clicks reach the wallpaper only on bare desktop.
- Frames are driven by the compositor's frame callbacks. A monitor whose
  wallpaper is fully covered gets none, so a hidden wallpaper does no work.
- The scene file is reloaded when it changes, so you can edit a running
  wallpaper.
- Only one daemon runs at a time. Its pid is kept in
  `$XDG_RUNTIME_DIR/wall-hunt.pid`, and `wall-hunt stop` uses it.
- On SIGTERM, SIGINT or the IPC `quit` command the daemon plays the fold-away
  animation and then exits. `wall-hunt stop` and `--replace` wait for that,
  so a new scene starts unfolding only after the old one has folded. If
  frames stop arriving (a monitor asleep, for example), the daemon quits
  anyway after 2.5 seconds.

**Turn off always-on VRR.** With variable refresh rate on all the time, the
panel follows the wallpaper's frame rate, which is uneven on a weak GPU.
Many panels change brightness slightly with the refresh rate, so the whole
screen flickers, most visibly in the dark corners. On Hyprland, set
`misc:vrr = 2`: VRR then turns on only for fullscreen windows, such as
games.

## Default configuration

What you get out of the box, and where each part is set.

**The daemon,** as the Illogical Impulse integration starts it
(`switchwall.sh`):

```sh
wall-hunt daemon ~/.local/revolt-os/wallpapers-live/eye-of-yhwh.lwall \
    --fps 30 --ipc "$XDG_RUNTIME_DIR/mpvpaper-wall-hunt.sock" --accent-from-ii --replace
```

30 fps (the scene asks for 60; `WALL_HUNT_FPS` changes it), accents from the
shell theme, and the IPC socket that the shell's pause controls use.

**Settings file,** `~/.config/wall-hunt/config.toml`. Every key is optional;
these are the defaults, used when the file or a key is missing. The daemon
reads the file again whenever it changes.

```toml
[terminal]
enabled = true            # turn the eye to a focused terminal
classes = ["kitty"]       # windows that count as terminals
idle = 0.0                # 0: always look at the focused terminal; 0.001: follow the moving mouse
look_at = "cursor"        # "cursor", "last_line" or "window"
pupil = 1.0               # pupil widening while a terminal has focus, 0..2
poll = 0.25               # seconds between checks
kitty_socket = "kitty-{pid}"

[scared]
enabled = true            # dart around in fear while no window has focus
idle = 3.0                # seconds the mouse must be still first

[music]
enabled = true            # look around on the beat while music plays (needs cava)
cava = "cava"             # the cava program
method = ""               # cava's input method; "" = cava's default
source = ""               # cava's input source; "" = what plays on the default output
low = 50                  # band cava listens to, Hz
high = 10000
follow = "accents"        # "accents" (kick, snare) or "all" (also hi-hats, small notes)
bass = 1.0                # how readily the bass alone makes a hit; 0 = off
threshold = 1.0           # how strong a hit must be; higher = only the strongest
min_gap = 0.05            # seconds between hits, at least
scared = true             # move on the hits in the frightened search
idle = true               # and in idle glances
reach = 0.6               # how far out the weakest hit throws the eye, 0..1
settle = 0.3              # how far it settles back after a hit, 0..0.9
pupil = 0.15              # pupil kick on a full-strength hit, 0..1; 0 = off
hold = 4.0                # seconds without a hit before random glances return
```

See [Terminal gaze](#terminal-gaze) for what each one does, and for the two
lines kitty needs.

**The eye in Eye of YHWH,** in `scenes/eye-of-yhwh.toml` (edit it, then
`wall-hunt pack` it into the live folder):

| Key | Value | Meaning |
| --- | --- | --- |
| `size` | `215` | half width in canvas pixels |
| `blink` | `[3, 8]` | seconds between blinks |
| `lash_top`, `lash_top_length` | `"thorns"`, `1.0` | sharp spikes on the upper lid |
| `lash_bottom`, `lash_bottom_length` | `"drips"`, `1.0` | ink drips under the lower lid |
| `lash_accent` | `0.4` | two in five lashes in the accent colour, the rest white |
| `lash_accent_shuffle` | `3.0` | which ones changes every 3 seconds, each at its own moment |
| `lash_motion` | `1.0` | gentle sway; the drips run, break off and fall |
| `look_range` | `[0.56, 0.25]` | the iris slides a little under the lids when it looks far aside |
| `look_reach` | `560` | the eye turns all the way only at the screen edge |
| `pupil_max` | `0.5` | pupil size with the cursor far away (default `0.9`); it narrows as the cursor comes close |

Every scene key and its default (what a scene gets when it leaves a key
out) is in [`src/scene.rs`](src/scene.rs); the eye's keys are listed under
[Make your own scene](#make-your-own-scene).

## Colour accents

The scenes are near-monochrome engravings with a slight violet cast. An
accent colours them: the iris and about half of the leaves most strongly,
then the rings, glow, click wave, other leaves, lightning, ash, bones,
branches, eyelids and background, each more lightly. Lashes and drips
are white, except the share set by `lash_accent`, which takes the accent.

```sh
wall-hunt daemon scene.lwall --accent '#c4a7e7,#ebbcba'   # primary, secondary
wall-hunt daemon scene.lwall --accent-from-ii             # follow the shell theme
wall-hunt daemon scene.lwall --accent-from-ii --accent-strength 0.6
```

- The primary colour tints most things. The secondary colour tints the
  lightning, the screen flash and the light that follows the cursor.
- `--accent-strength K` scales everything, from 0 (none) to 1 (default).
- `--accent-from-ii` follows the Illogical Impulse theme: the accents are
  `primary` and `secondary` from
  `~/.local/state/quickshell/user/generated/colors.json`, the colours the
  shell generated for its own UI, whatever they came from (Material You from
  the wallpaper or from a seed colour, or a named scheme). Those are pastel
  UI colours, so the scene keeps their hue but pushes saturation and
  brightness up, to read as a strong accent on the engraving.
  - With Material You colours taken from the wallpaper itself, the scene is
    tinted with its own lavender. The violet cast of the scenes is there so
    that the shell gets a violet palette (primary about `#cfbdfe`) instead of
    the blue fallback it picks for grey images.
  - The daemon watches the file, and a theme change fades in on the running
    wallpaper within a second.
  - To change palettes, use `wall-hunt-palette` (see
    [Palettes](#palettes)).
- `wall-hunt render` takes the same options.

## Terminal gaze

On Hyprland, the eye knows when you are in a terminal:

- While a terminal window has focus, the pupil widens.
- The eye looks at the text cursor in the terminal, where you type. It
  follows the cursor as it moves, whatever the window's size, position and
  font size. With `look_at = "last_line"` it looks at the end of the last
  line of text instead: the prompt, or the newest output of a running
  command.
- By default it keeps looking there even while you move the mouse. Set
  `idle` to share: with `0.001` the eye follows the moving mouse and goes
  back to the terminal the moment it stops; with `1` it waits a second of
  stillness first.
- If the terminal is on another monitor, the eye looks toward it.
- While the terminal asks for a password (sudo, su, passwd, ssh, a script's
  `read -s`), the eye looks as far away from the terminal as it can, so it
  does not peek. Once the password is in, it turns back.
- When hashcat or an aircrack-ng tool (aircrack-ng, airmon-ng,
  airodump-ng, aireplay-ng) starts in the terminal, the pupil opens as wide
  as it goes, until it fills the whole iris, and stays so while the
  program runs. It narrows again as soon as the program exits.

Settings are in `~/.config/wall-hunt/config.toml`, section `[terminal]`.
Copy [`config.example.toml`](config.example.toml) there to start; every key
is optional. The daemon reads the file again whenever you save it, so
changes apply to the running wallpaper.

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `true` | `false` turns the feature off |
| `classes` | `["kitty"]` | window classes that count as terminals, as `hyprctl activewindow` shows them |
| `idle` | `0` | seconds the mouse must stay still before the eye turns to the terminal; `0`: while a terminal has focus the eye always looks at it, and the cursor only gets its attention in other windows |
| `look_at` | `"cursor"` | `"cursor"`: kitty's text cursor; `"last_line"`: end of the lowest line with text; `"window"`: the lower left part of the window |
| `pupil` | `1.0` | how much wider the pupil gets while a terminal has focus: `0` none, `2` very wide |
| `poll` | `0.25` | seconds between checks of the focused window |
| `look_away_on_password` | `true` | look away from the focused terminal while it asks for a password; `false` keeps looking at it |
| `crackers` | `["hashcat", "aircrack-ng", "airmon-ng", "airodump-ng", "aireplay-ng"]` | process names that open the pupil all the way while they run in the focused terminal; `[]` turns this off |
| `kitty_socket` | `"kitty-{pid}"` | kitty's remote control socket; `{pid}` is the focused kitty's pid, a relative path starts in `$XDG_RUNTIME_DIR` |

To turn it off:

```toml
[terminal]
enabled = false
```

### Let kitty tell where the text is

For `cursor` and `last_line`, wall-hunt asks kitty over its remote control
socket. Add this to `~/.config/kitty/kitty.conf` and open a new kitty:

```conf
allow_remote_control socket-only
listen_on unix:${XDG_RUNTIME_DIR}/kitty
```

kitty appends its pid to the socket name (`kitty-12345`), which is what the
default `kitty_socket` expects. wall-hunt sends only two read-only commands
to the focused kitty: `ls` (rows and columns of the focused window) and
`get-text` (the visible screen with the cursor position, to find the
cursor or the last line). It computes the
point from the window's rectangle as Hyprland reports it, so it scales with
any window size and font size.

Security: anything that can open the socket can control kitty, including
typing into it. The socket is in `$XDG_RUNTIME_DIR`, which only your user
can open. `socket-only` also stops programs running inside kitty from
controlling it through escape codes, which `allow_remote_control yes`
allows. Kittens started with `launch --allow-remote-control` still work.

Without the socket, or with another terminal, the eye looks at the lower
left part of the window, where a prompt usually is. The daemon log says
once when it cannot reach kitty.

Limits:

- With kitty splits (several kitty windows in one OS window), the point is
  computed as if the focused split filled the whole window, so it is only
  roughly right.
- kitty's margins and tab bar shift the text by a few pixels from where
  wall-hunt expects it. The eye looks at an area, not a pixel, so this does
  not show.

### How the eye knows a password is asked

wall-hunt finds the terminal device of the shell in the focused window and
reads its settings, the way `stty -a` does. It never reads from or writes to
the terminal, so it cannot see what you type. A program that asks for a
password turns echo off:

- Echo off with line mode on (`sudo` without `pwfeedback`, `passwd`, `ssh`,
  `read -s`) is a password prompt.
- Echo off with line mode off is what shells and full-screen programs such
  as vim use, and also `sudo` with `pwfeedback` (asterisks as you type).
  Then the eye looks away only if the foreground job has sudo, sudo-rs,
  su, doas, login or a terminal pinentry that has not started a command
  yet. `sudo` running a command has a child, so during `sudo pacman -Syu`
  the eye reads along as usual.

With kitty's socket set up (above), wall-hunt checks the focused kitty
window. Without it, it checks every shell the terminal started, so a
password prompt in another tab of the same terminal also turns the eye
away.

The eye turns away up to `poll` seconds after the prompt appears, 0.25 s by
default.

### How the eye knows a password is cracked

wall-hunt looks in `/proc` for a process named in `crackers` anywhere below
the shell of the focused window: `sudo hashcat ...`, a script that runs
aircrack-ng and a job in the background all count. It matches the process
name (`/proc/PID/comm`, the first 15 characters), not the command line. As
with passwords, without kitty's socket every shell of the terminal is
checked.

The check runs every `poll` seconds, so the pupil starts to open up to
0.25 s after the program starts, and reaches its full width about half a
second later. It starts to narrow at the first check after the program
exits. A program that runs for less than one `poll` may slip between two
checks.

Cost: a background thread asks Hyprland for the focused window four times a
second, and kitty only while a kitty window has focus, both over local
sockets. While a terminal has focus it also reads the terminal's settings
and the process list in `/proc`. It sleeps while the wallpaper is paused or
hidden. Drawing is not affected.

## Frightened search

On Hyprland, when no window has focus (an empty workspace, for example) and
the mouse has not moved for 3 seconds, the eye starts searching for
something in fear: it jumps from spot to spot every 0.1 to 0.6 seconds,
mostly to the edge of what it can see and sometimes back near the last
spot, and its pupil widens and trembles. Moving the mouse brings back its
attention to the cursor at once; focusing a window ends the search too.

Settings, in section `[scared]` of `~/.config/wall-hunt/config.toml`:

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `true` | `false` turns the search off; the eye then follows the cursor or wanders as before |
| `idle` | `3.0` | seconds the mouse must stay still before the search starts; `0` starts it as soon as nothing has focus |

The search works even with `[terminal] enabled = false`. While music
plays, the eye jumps on the beat instead, see [Music beat](#music-beat).

## Music beat

While music plays, an eye that looks around follows the accents of the
music (kick, snare and other strong hits) instead of looking around at
random: each one throws it to the other side at once, the stronger the
hit, the further. After each hit it settles back a little as the sound
fades, and its pupil kicks wider for a moment, by the hit's strength. The
hits come as unevenly as they do in the song; no tempo is imposed. This applies
to the [frightened search](#frightened-search) and to the quick idle
glances when the eye has nothing to watch (the cursor is on another
monitor, or the scene turns `eye_tracking` off). It never takes the eye off
the cursor or off a focused terminal. After 4 seconds without a hit, the
eye looks around at random again.

It needs [cava](https://github.com/karlstav/cava) (`pacman -S cava`).
wall-hunt runs it with a config of its own, written to
`$XDG_RUNTIME_DIR/wall-hunt-cava.conf`, which splits 50 Hz to 10 kHz into
8 bands and prints them as text 60 times a second at a fixed gain; your
own cava config is not touched.

**The same sound gets the same reaction all through a song.** Nothing in
the detection depends on how loud the last few seconds were: cava's
autosens is off (it keeps changing the gain, so a kick would come out
softer after a loud passage), and hits and their strength are measured on
a fixed scale. A different song can react differently to similar sounds,
since its mix is its own. The system volume changes nothing: cava reads
the output before the volume control.

The bands go on a log scale, like decibels, down to about -70 dB. On it a
louder or softer song only shifts every level by the same amount, so a
song mastered 10 dB softer still keeps over 90% of its hits, as strong.
A hit is the first frame where the spectral flux (how much the bands rose
since the last frame) crosses a fixed bar, measured two ways at once: over
all the bands, counting the kick and snare bands fully and the top ones
little or not at all, and over the bass alone (50 to 190 Hz), so a bass
note or a kick lost in a busy mix still counts. That gives about 1.3 hits a
second on a pop song, and 2.5 to 3.5 on folk dance and hardstyle. The kick,
the snare, bass notes and other strong accents give hits; hi-hats, small
notes, held notes and a steady bass line do not. A hit's strength is how
much the level rose to it from the frames just before. Sound must go on for
a second before it counts as music, so a notification does not move the
eye. cava itself adds about 25 ms.

cava runs only while the wallpaper draws: it stops about 3 seconds after
the wallpaper is paused or covered, and starts again when it draws. It
costs about 2% of one core. Without cava, the eye looks around at random
as before.

Settings, in section `[music]` of `~/.config/wall-hunt/config.toml`:

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `true` | `false` turns it off and does not run cava |
| `cava` | `"cava"` | the cava program, a name in `PATH` or a path |
| `method` | `""` | cava's input method (`pipewire`, `pulse`, ...); empty leaves cava's default |
| `source` | `""` | cava's input source; empty is what plays on the default output |
| `low`, `high` | `50`, `10000` | the band cava listens to, in Hz; `40`, `150` follows only the bass |
| `follow` | `"accents"` | which sounds move the eye: `"accents"` (kick, snare, other strong hits) or `"all"` (also hi-hats, cymbals and small notes) |
| `bass` | `1.0` | how readily the bass on its own (50 to 190 Hz: bass notes, a kick lost in the mix) makes a hit; higher catches softer bass notes, `0` lets the bass count only among the other bands |
| `threshold` | `1.0` | scales the fixed bar a hit must cross; higher takes only the strongest hits, lower catches softer ones (try `0.7` for quiet acoustic music) |
| `min_gap` | `0.05` | hits closer together than this many seconds count as one; `0.05` (3 frames) is the shortest that never splits one sound into two hits; raise it for calmer movement |
| `scared` | `true` | move on the hits during the frightened search; `false` keeps it darting at random |
| `idle` | `true` | move on the hits during idle glances; `false` keeps them random |
| `reach` | `0.6` | how far out the weakest hit throws the eye, 0 to 1; the strongest throw it all the way, and the frightened search goes 0.1 further |
| `settle` | `0.3` | share of the way back towards the middle the eye settles after a hit as its sound fades, 0 to 0.9; `0` holds it still |
| `pupil` | `0.15` | how much wider a full-strength hit kicks the pupil, 0 to 1; `0` turns the kick off |
| `hold` | `4.0` | seconds without a hit before the eye looks around at random again |

Every key takes effect within a second of saving the file, without a
restart. Changing `enabled`, `follow`, `threshold`, `min_gap`, the band or
the cava keys restarts cava, which takes a moment to find the music again.

### Music settings in a shell

wall-hunt has no settings window of its own: a shell that wants switches
and sliders for these settings only has to write `config.toml`, and the
running daemon picks the change up. A small helper does it safely for one
key at a time, leaving the other sections and keys as they are. Save it as
`~/.local/bin/wall-hunt-set` and make it executable:

```sh
#!/bin/sh
# wall-hunt-set SECTION KEY VALUE: set one key in wall-hunt's config.toml.
# Strings need their TOML quotes: wall-hunt-set music follow '"all"'
f="${XDG_CONFIG_HOME:-$HOME/.config}/wall-hunt/config.toml"
mkdir -p "${f%/*}" && touch "$f"
grep -q "^\[$1\]" "$f" || printf '\n[%s]\n' "$1" >> "$f"
if sed -n "/^\[$1\]/,/^\[/p" "$f" | grep -q "^$2 *="; then
    sed -i "/^\[$1\]/,/^\[/ s|^$2 *=.*|$2 = $3|" "$f"
else
    sed -i "/^\[$1\]/a $2 = $3" "$f"
fi
```

Then, for example, `wall-hunt-set music enabled false` turns the music
beat off, and `wall-hunt-set music reach 0.8` makes every move bigger.
The same works for `[terminal]` and `[scared]`.

**In Illogical Impulse,** the settings app is made of QML pages in
`modules/ii/settings/pages/` of the quickshell config (for example
`QuickConfig.qml`). This repository's patch does not add music settings
there, but they take a few lines. II keeps its own options in its JSON
config; these go to wall-hunt's file instead, through the helper above,
started with a Quickshell `Process`. A switch and a slider, placed inside
a section of such a page:

```qml
ConfigSwitch {
    buttonIcon: "music_note"
    text: "Wallpaper eye follows the music"
    checked: true
    onCheckedChanged: wallHuntSet.exec(["wall-hunt-set", "music", "enabled", checked ? "true" : "false"])
}
ConfigSlider {
    buttonIcon: "open_with"
    text: "Move size"
    from: 0; to: 1; stepSize: 0.05
    value: 0.6
    onMoved: wallHuntSet.exec(["wall-hunt-set", "music", "reach", value.toFixed(2)])
}
Process { id: wallHuntSet }
```

`Process` needs `import Quickshell.Io` at the top of the page. `checked`
and `value` above start from the defaults; to show what the file holds,
read it at start with another `Process` (for example `grep` on
`config.toml`) and set them from its output. Use full paths
(`$HOME/.local/bin/wall-hunt-set`) if `~/.local/bin` is not in the `PATH`
that quickshell runs with. Other shells (Waybar, eww, AGS) can call the
same helper from a button or a slider.

## Pause over IPC

`--ipc SOCKET` creates a Unix socket that speaks a small part of mpv's JSON
IPC, so tools written for mpvpaper can control wall-hunt too:

| Request | Effect |
| --- | --- |
| `{"command":["get_property","pause"]}` | replies `{"data":false,"error":"success"}` |
| `{"command":["set_property","pause",true]}` | pauses (the scene freezes, about 0.5% CPU) |
| `{"command":["cycle","pause"]}` | toggles |
| `{"command":["quit"]}` | exits |

```sh
echo '{"command":["set_property","pause",true]}' | socat - UNIX-CONNECT:SOCKET
```

## Illogical Impulse and quickshell

[Illogical Impulse](https://github.com/end-4/dots-hyprland) (end-4 dots) is a
Hyprland desktop built on quickshell. It already supports video wallpapers:
its `switchwall.sh` starts mpvpaper with an IPC socket per monitor, and the
shell makes its own background layer transparent, so the video shows through.
The shell's pause button and its pause-on-battery setting talk to those
sockets.

wall-hunt plugs into the same mechanism. Its daemon pretends to be mpvpaper
where it matters: it draws on the background layer and answers mpv's `pause`
IPC on `$XDG_RUNTIME_DIR/mpvpaper-wall-hunt.sock`. The shell needs a few
changes, all in [`integrations/illogical-impulse/quickshell-ii.patch`](integrations/illogical-impulse/quickshell-ii.patch).

### Install

```sh
integrations/illogical-impulse/install.sh ~/.config/quickshell/ii
```

Give it your quickshell config directory; the default is
`~/.config/quickshell/ii`. If unsure, check the running shell with
`pgrep -a qs`. The script:

1. builds wall-hunt and installs it to `~/.local/bin/wall-hunt`;
2. packs every scene from `scenes/` into the live wallpapers folder,
   `~/.local/revolt-os/wallpapers-live/`;
3. applies the patch: with `git apply --3way` if the config is a git
   repository, otherwise with `patch`, keeping `*.orig` backups. A second run
   notices that the patch is already in;
4. copies `config.example.toml` to `~/.config/wall-hunt/config.toml`, unless
   you already have one (see [Terminal gaze](#terminal-gaze); kitty needs
   the two lines described there).

Quickshell reloads changed files by itself. Open the wallpaper picker: the
live scenes are at the top of every folder's list, with a rendered frame as
their thumbnail. Pick one.

The patch was made against end-4's `ii` config as of autumn 2026. If parts of
it do not apply to your version, `git apply --3way` leaves conflict markers.
The next section says what each change does, so you can redo it by hand.

### What the patch changes

**`scripts/colors/switchwall.sh`**: the script the picker runs.

- Defines `WALL_HUNT_BIN` (default `~/.local/bin/wall-hunt`),
  `WALL_HUNT_SOCKET` (`$XDG_RUNTIME_DIR/mpvpaper-wall-hunt.sock`) and
  `WALL_HUNT_FPS` (default 30, so a weak integrated GPU does not run flat
  out).
- For a `.lwall` path, before the video branch:
  1. renders one frame with `wall-hunt render --time 8` to
     `~/.config/hypr/custom/scripts/mpvpaper_thumbnails/<name>.png`, at the
     monitor's size;
  2. sets `background.thumbnailPath` to that frame and
     `background.wallpaperPath` to the scene;
  3. starts `wall-hunt daemon <scene> --fps $WALL_HUNT_FPS --ipc $WALL_HUNT_SOCKET --accent-from-ii --replace`
     with `setsid -f`, logging to `$XDG_RUNTIME_DIR/wall-hunt.log`;
  4. writes `~/.config/hypr/custom/scripts/__restore_video_wallpaper.sh`,
     which Illogical Impulse runs when Hyprland starts, so the scene comes
     back after a login;
  5. hands the frame to matugen, so Material You colours come from the
     scene.
- `kill_existing_mpvpaper` also runs `wall-hunt stop`, so choosing an image
  or a video stops the scene.
- `check_and_prompt_upscale` skips `.lwall` files. Otherwise it asks whether
  to upscale a "small image" it cannot measure, and waits for an answer.

**`scripts/colors/applycolor.sh`**: a fix unrelated to scenes. It reloaded
kitty with `kill -SIGUSR1 $(pidof kitty)`, but the script sets `IFS` to a
newline, so with several kitty processes all their pids reached `kill` as one
invalid argument (`kill: '70674 67301 ...': not a pid`) and no open kitty
window took the new colours. It now uses `pkill -USR1 -x kitty`.

**Treat `.lwall` like a video.** These files test the wallpaper path for
video extensions; the patch adds `.lwall` to each test:

| File | Effect |
| --- | --- |
| `modules/common/Appearance.qml` | colours and blur use the thumbnail |
| `modules/ii/background/Background.qml` | the shell's background turns transparent, so the scene shows |
| `modules/ii/background/widgets/AbstractBackgroundWidget.qml` | desktop widgets behave as with a video |
| `modules/ii/settings/pages/QuickConfig.qml` | the settings preview shows the thumbnail |

**Show the thumbnail instead of the scene file.** These places load the
wallpaper path as an image, which fails for videos and scenes; the patch
makes them use `background.thumbnailPath` for both:
`modules/ii/lock/LockSurface.qml` (lock screen),
`modules/ii/sidebarRight/SidebarRightContent.qml` (sidebar banner),
`modules/ii/background/widgets/usercard/UserCardWidget.qml`,
`modules/ii/wallpaperSelector/WallpaperSelectorContent.qml` (picker
background) and `modules/ii/overview/NiriOverview.qml`.

**The picker.**

- `services/Wallpapers.qml`:
  - adds `lwall` to the picked extensions;
  - adds a second folder model for `~/.local/revolt-os/wallpapers-live`, whose
    scenes are put first in every folder's list (and first among search
    results);
  - keeps them pinned there: dragging and the custom order ignore them.
- `modules/ii/wallpaperSelector/WallpaperDirectoryItem.qml`: gives `.lwall`
  tiles a thumbnail, and generates it on the spot, since the folder's batch
  thumbnail job does not cover the live folder.
- `modules/common/widgets/ThumbnailImage.qml` and
  `scripts/thumbnails/generate-thumbnails-magick.sh`: make thumbnails of
  `.lwall` files with `wall-hunt render` instead of ImageMagick. They go to
  the usual freedesktop cache, `~/.cache/thumbnails/<size>/<md5 of URI>.png`.
  The patch also fixes the quoting of the temporary file name in
  `ThumbnailImage.qml`, which only worked by accident.

### Using it

- **Add your own scenes:** put `.lwall` files in
  `~/.local/revolt-os/wallpapers-live/`. They appear in the picker right
  away.
- **Pause:** the shell's live-wallpaper pause button and its pause-on-battery
  setting control the scene, because `services/LiveWallpaper.qml` talks to
  every `mpvpaper-*.sock`.
- **Accents:** with a named colour scheme the scene takes its colours. With
  Material You the shell takes its colours from the scene instead.
- **Go back to a normal wallpaper:** pick an image or a video. The scene
  stops and the restore script is rewritten for the new wallpaper.
- **Remove the integration:** `git -C <config> apply -R <patch>`, or restore
  the `*.orig` files.

Caveat from Illogical Impulse itself: `switchwall.sh` runs
`pkill -f mpvpaper`, which also kills any other process whose command line
contains "mpvpaper".

### Palettes

`wall-hunt-palette` (installed by `install.sh` next to `wall-hunt`) switches
the colour palette of the whole desktop while the shell stays on Material
You. Material You builds every colour from one seed: the shell UI, GTK and Qt
apps, the terminal, and through `--accent-from-ii` the eye and leaves of the
wallpaper. The script picks that seed:

```sh
wall-hunt-palette list            # presets, with colour swatches
wall-hunt-palette gruvbox         # a preset
wall-hunt-palette '#e0455a'       # any colour
wall-hunt-palette wallpaper       # back to colours from the wallpaper
wall-hunt-palette                 # show the current setting
wall-hunt-palette --type scheme-expressive nord   # also set the scheme type
```

Presets: violet, gruvbox, gruvbox-red, catppuccin, rose-pine, dracula, nord,
tokyo-night, kanagawa, everforest, solarized, crimson, emerald, amber, ocean.
They set the hue and mood of each palette; Material You makes its own tones
from it, so they are not exact copies of those themes.

Unlike a named scheme (Settings > colour scheme), whose terminal colours are
fixed, Material You harmonizes the terminal colours towards the seed: red,
green, blue and the rest take on the accent, as they do with an image
wallpaper.

Under the hood it calls II's own
`switchwall.sh --scheme-name clear --color HEX --noswitch` (or `--noswitch
--image <current wallpaper>` for `wallpaper`), so the wallpaper is left
alone: a running scene is not restarted, it only fades to the new accents.
II's own output (logs of the KDE colour tool, a harmless traceback when
KWin is not running) goes to `$XDG_RUNTIME_DIR/wall-hunt-palette.log`; the
script prints only the new setting, or the end of the log if II fails.

It works on the quickshell config `install.sh` patched; run from the repo
without installing, it uses the config quickshell is running. Set `II_DIR`
to point it at another one.

### Other shells and compositors

Without Illogical Impulse, start the daemon yourself, for example from
Hyprland's config:

```
exec-once = ~/.local/bin/wall-hunt daemon ~/.local/revolt-os/wallpapers-live/eye-of-yhwh.lwall --accent '#c4a7e7'
```

If another program draws an opaque wallpaper (hyprpaper, swww, a shell
background), stop it or run wall-hunt with `--layer bottom`.

## Make your own scene

Copy a file from `scenes/`, edit it while `wall-hunt preview` has it open,
and watch it reload. When it looks right, `wall-hunt pack` it.

A scene is a stack of layers. Each layer has a `depth` (parallax amount),
`blur` (fake depth of field) and `fog` (fade toward the background). Layers
hold elements:

| Element | What it draws | Mouse reaction |
| --- | --- | --- |
| `eye` | engraved eye with lids, lashes and iris. Lashes per lid: `lash_top` and `lash_bottom` are `none`, `fine` (thin soft strokes), `thorns` (sharp spikes hooking outward), `modern` (straight strokes of one width, slanted outward) or `drips` (ink running off the lid in streaks that end in a drop, like tears; with `lash_motion` they grow, drip and start again; meant for the lower lid), sized by `lash_top_length` and `lash_bottom_length`; `lash_accent` draws that share of lashes, picked at random, in the accent colour (0..1; the others are white), and `lash_accent_shuffle` picks new ones every that many seconds, each lash at its own moment with a fade (`0`: always the same); `lash_motion` makes them sway (0 still, 1 default). The older `lashes`, `lash_style` and `lash_length` still work. `look_range` sets how far the iris travels (default `[0.45, 0.16]`; larger lets it slide partly under the lids); `look_reach` sets how far the cursor must be for the eye to turn all the way (default `0`: 2.5 eye sizes, about a quarter screen; `560` spreads the motion over the whole screen). `pupil_max` sets the pupil size with the cursor far away (default `0.9`). `pupil_text` engraves text in place of the pupil (one word per line, or one line per `\n`), `text_scale` sizes it | follows the cursor; the pupil (or text) is wide when the cursor is far and narrow when it is close; blinks on click; turns to a focused terminal, away from it while it asks for a password, and opens the pupil all the way while a password cracker runs there ([Terminal gaze](#terminal-gaze)) |
| `heart` | engraved anatomical heart, beating | beats faster as the cursor comes closer; beats hard on click |
| `skull` | engraved skull with ember eyes | eyes follow the cursor and glow brighter nearby; jaw snaps on click |
| `branches` | a branching tree grown from a seed, with leaves; `roots` set its trunks, and a root's `offset` starts it away from the centre (under an eye, for example) | grows in on start, sways, bends away from the cursor; shockwaves tear some leaves off, which fall and grow back |
| `arm` | skeletal arm and hand (2-bone IK) | reaches for the cursor, fingers close when close; flinches from shockwaves |
| `ring` | rotating ring, optionally broken into arcs; `style` is `ticks`, `hoop` (double line with notches) or `beads` | none |
| `rays` | streaks flying outward from a centre | speed up after lightning |
| `particles` | falling leaves or rising ash | blown by fast cursor movement and by shockwaves |
| `lightning` | random strikes with a screen flash | with `click = "lightning"`, a click strikes at the cursor |
| `glow` | soft pulsing light | none |

`[style]` sets the scene's colours: `background`, `paper` (light strokes) and
`ink` (dark strokes) as RGB from 0 to 1, plus `vignette`, `grain` and
`hatch_density`.

`[interaction]` sets how the scene reacts:

- `click`: `shockwave` (default), `lightning`, `regrow` or `none`. A
  shockwave is an engraved ring that spreads from the cursor and hits every
  element it passes.
- `wave_force`: how hard a shockwave pushes things: `0` keeps only the
  ring, `1` is the default.
- `parallax`, `repel_radius`, `repel_strength`, `eye_tracking`, `gusts`.

The engraving font for `pupil_text` has A–Z, a–z, 0–9, space and `. - !`;
other characters are skipped.

Every field and its default is documented in [`src/scene.rs`](src/scene.rs).
The binary layout is in [docs/FORMAT.md](docs/FORMAT.md).

Coordinates use a virtual 1920x1080 canvas with (0, 0) in the centre and +y
pointing down. Wider screens show more of the canvas at the sides.

## How it works

| File | Role |
| --- | --- |
| `src/scene.rs` | the scene schema, shared by TOML and `.lwall` |
| `src/format.rs` | the `.lwall` chunk container: a MessagePack scene, deflated, with CRCs |
| `src/sim.rs` | expands generators (trees, rays, particles), runs animation, springs and mouse interaction, and emits a list of primitives each frame |
| `src/font.rs` | single-stroke vector font for engraved text |
| `src/shader.wgsl` | draws every primitive as an instanced quad. Each kind has its own fragment entry point, which evaluates a signed distance field for the shape and shades it with ink hatching whose line width follows the lighting, so everything looks engraved |
| `src/render.rs` | one wgpu pipeline per primitive kind, drawn in runs in painting order, for windows and for headless PNG output |
| `src/theme.rs` | accent colours: fixed, or read from Illogical Impulse, with fading |
| `src/daemon.rs` | the layer-shell wallpaper daemon: one surface per monitor, frame callbacks, Hyprland cursor, mpv-style IPC, pid file |
| `src/gaze.rs` | terminal gaze: finds the focused terminal and the end of its text (Hyprland and kitty), reads `config.toml` |
| `src/beat.rs` | music beat: runs cava, finds the accents of the music and their strength |
| `src/preview.rs` | the winit preview window |
| `integrations/illogical-impulse/` | the quickshell patch and its install script |

## Roadmap

- Read the cursor from the compositor on Sway and KDE too, not only Hyprland.
- Pause on battery without a shell telling it to.
- More elements (candles, crows, moths), and an `IMGS` chunk for embedding
  your own line-art layers.
