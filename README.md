# wall-hunt

Procedural live wallpapers in a monochrome ink-engraving style: a watching
eye, roots, leaves, bones. A wallpaper is not a video. It is a small `.lwall`
file that describes a scene (shapes, seeds, timings and how it reacts to the
mouse), and the player draws it in real time on the GPU.

| Death Roots | Bone Halo |
| --- | --- |
| ![Death Roots](docs/death-roots.jpg) | ![Bone Halo](docs/bone-halo.jpg) |

Status: prototype. It runs as a desktop wallpaper on Wayland compositors with
`wlr-layer-shell` (Hyprland, Sway, river, KDE), and has a preview window for
editing scenes.

## Why not video

| | MP4 reference (15 s, 1080p) | `.lwall` scene |
| --- | --- | --- |
| Size | 11–14 MB | under 1 KB |
| Length | 15–19 s, visible jump on loop | endless, nothing repeats exactly |
| Resolution | fixed 1920x1080 | any size, drawn at native resolution |
| Interaction | none | parallax, branches bend away from the cursor, the eye watches it, hands reach for it, click sends a shockwave |
| CPU in preview | video decode | about 6% of one core at 60 fps (Intel Tiger Lake iGPU) |

## Build

Requires Rust (edition 2024) and a GPU with Vulkan, Metal, DX12 or GL.

```sh
cargo build --release
```

## Use

```sh
# Open a scene in a preview window. TOML sources reload when you save them.
wall-hunt preview scenes/death-roots.toml
wall-hunt preview scenes/bone-halo.lwall

# Compile a TOML source into the binary format, and back.
wall-hunt pack scenes/death-roots.toml            # -> scenes/death-roots.lwall
wall-hunt unpack scenes/death-roots.lwall out.toml

# Show what is inside a file and verify its checksums.
wall-hunt info scenes/death-roots.lwall

# Render one frame to PNG without a window (for thumbnails or tests).
wall-hunt render scenes/bone-halo.toml frame.png --time 8 --size 1920x1080 --mouse -350,150 --click-at 7.9
```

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
wall-hunt daemon scenes/death-roots.lwall          # all monitors
wall-hunt daemon scene.lwall --output eDP-1 --fps 30
wall-hunt stop
```

The daemon puts one layer surface on each monitor, on the `background` layer
by default. Use `--layer bottom` when another program draws an opaque
wallpaper above the background layer. `--replace` stops a daemon that is
already running.

- Cursor: on Hyprland the position comes from its IPC socket, so the scene
  follows the cursor even over windows. Elsewhere it follows the cursor only
  over bare desktop.
- Clicks reach the wallpaper only on bare desktop.
- Covered monitors get no frame callbacks from the compositor, so a hidden
  wallpaper does no work.
- The scene file is reloaded when it changes.
- Cost: about 2% of one CPU core at 60 fps on an Intel UHD 620-class GPU.

### Colour accents

The scenes are near-monochrome engravings with a slight violet cast, so a
shell that takes Material You colours from the wallpaper gets a violet palette
instead of the blue fallback it picks for grey images. An accent tints the
iris and the rings most, then the glow, click wave, lightning, leaves, ash,
bones, branches, eyelids and background, each lightly:

```sh
wall-hunt daemon scene.lwall --accent '#c4a7e7,#ebbcba'   # primary, secondary
wall-hunt daemon scene.lwall --accent-from-ii             # follow the shell theme
```

`--accent-from-ii` reads the Illogical Impulse theme. With a named scheme
(`appearance.palette.namedScheme`) or a manual `accentColor`, the accents are
`primary` and `secondary` from `~/.local/state/quickshell/user/generated/colors.json`.
With Material You colours, which the shell takes from the wallpaper itself, the
scene keeps its own colours. The daemon watches both files and fades the
accent in or out when the theme changes. `--accent-strength K` (0 to 1) scales
the effect. `wall-hunt render` takes the same options.

### Pause over IPC

`--ipc SOCKET` creates a socket that speaks a small part of mpv's JSON IPC:
`get_property`, `set_property` and `cycle` on `pause`, and `quit`. Tools
written for mpvpaper can pause and resume the wallpaper with it:

```sh
echo '{"command":["set_property","pause",true]}' | socat - UNIX-CONNECT:SOCKET
```

A paused wallpaper uses about 0.5% of one core.

### Illogical Impulse (end-4 dots)

Illogical Impulse runs video wallpapers with mpvpaper from
`scripts/colors/switchwall.sh`. To make it treat `.lwall` scenes the same way:

1. Install the binary: `install -m755 target/release/wall-hunt ~/.local/bin/`.
   Set `WALL_HUNT_BIN` if you put it elsewhere.
2. In `switchwall.sh`, for a `.lwall` path:
   - render one frame to `mpvpaper_thumbnails/` with `wall-hunt render`, for
     colour generation;
   - start `wall-hunt daemon <scene> --ipc $XDG_RUNTIME_DIR/mpvpaper-wall-hunt.sock --accent-from-ii --replace`;
   - write `__restore_video_wallpaper.sh`, so the scene comes back at login;
   - skip the upscale prompt.

   Run `wall-hunt stop` wherever the script kills mpvpaper.
3. Add `|| path.endsWith(".lwall")` to the `wallpaperIsVideo` checks in
   `Appearance.qml`, `Background.qml` and `AbstractBackgroundWidget.qml`. The
   shell's own background then turns transparent and shows the scene.
4. Add `"lwall"` to `extensions` in `services/Wallpapers.qml`, and render
   picker thumbnails with `wall-hunt render` in `ThumbnailImage.qml` and
   `generate-thumbnails-magick.sh`.

Then pick a `.lwall` in the wallpaper picker. The scene follows the shell's
pause button and its pause-on-battery setting, because `LiveWallpaper.qml`
talks to every `mpvpaper-*.sock`.

## Make your own scene

Copy one of the files in `scenes/`, edit it while `wall-hunt preview` is
open, and watch it reload. When it looks right, `wall-hunt pack` it.

A scene is a stack of layers. Each layer has a `depth` (parallax amount),
`blur` (fake depth of field) and `fog` (fade toward the background). Layers
hold elements:

| Element | What it draws | Mouse reaction |
| --- | --- | --- |
| `heart` | engraved anatomical heart, beating | beats faster as the cursor comes closer; beats hard on click |
| `eye` | engraved eye with lids, lashes and iris | follows the cursor, pupil narrows when it is close, blinks on click |
| `skull` | engraved skull with ember eyes | eyes follow the cursor and glow brighter nearby; jaw snaps on click |
| `branches` | a branching tree grown from a seed, with leaves | grows in on start, sways, bends away from the cursor; shockwaves do not move it, but tear some leaves off, which fall and grow back |
| `arm` | skeletal arm and hand (2-bone IK) | reaches for the cursor, fingers close when close; flinches from shockwaves |
| `ring` | rotating ring, optionally broken into arcs; `style` is `ticks`, `hoop` (double line with notches) or `beads` | none |
| `rays` | streaks flying outward from a center | speed up after lightning |
| `particles` | falling leaves or rising ash | blown by fast cursor movement and by shockwaves |
| `lightning` | random strikes with a screen flash | with `click = "lightning"`, a click strikes at the cursor |
| `glow` | soft pulsing light | none |

What a click does is set per scene in `[interaction]`: `shockwave` (default),
`lightning`, `regrow` or `none`. A shockwave is an engraved ring that spreads
from the cursor and hits every element it passes.
`wave_force` in `[interaction]` sets how far it moves things: `0` keeps
only the visual ring, `1` is the default, higher is stronger.

Every field and its default is documented in [`src/scene.rs`](src/scene.rs).
The binary layout is in [docs/FORMAT.md](docs/FORMAT.md).

Coordinates use a virtual 1920x1080 canvas with (0, 0) in the center and +y
pointing down. Wider screens show more of the canvas at the sides.

## How it works

- `src/scene.rs`: the scene schema, shared by TOML and `.lwall`.
- `src/format.rs`: the `.lwall` chunk container.
- `src/sim.rs`: expands generators (branch trees, rays, particles), runs
  animation, springs and mouse interaction, and emits a list of primitives
  each frame.
- `src/shader.wgsl`: draws every primitive as an instanced quad. The fragment
  shader evaluates a signed distance field for the shape and shades it with
  ink hatching whose line width follows the lighting, so everything looks
  engraved rather than smoothly shaded.
- `src/render.rs`: the wgpu pipeline, for windows and for headless PNG output.
- `src/preview.rs`: the winit preview window.

## Roadmap

- Read the cursor from the compositor on Sway and KDE too, not only Hyprland.
- Pause on battery without a shell telling it to.
- More elements (candles, crows, moths), and an `IMGS` chunk for
  embedding your own line-art layers.
