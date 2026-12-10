# wall-hunt

Procedural live wallpapers in a monochrome ink-engraving style: a watching
eye, roots, leaves, bones. A wallpaper is not a video. It is a small `.lwall`
file that describes a scene (shapes, seeds, timings and how it reacts to the
mouse), and the player draws it in real time on the GPU.

| Death Roots | Bone Halo |
| --- | --- |
| ![Death Roots](docs/death-roots.jpg) | ![Bone Halo](docs/bone-halo.jpg) |

Status: prototype. It opens a preview window. It does not run as a desktop
background yet (see [Roadmap](#roadmap)).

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

- Run as a real background: a `wlr-layer-shell` surface on Wayland
  (Hyprland, Sway, KDE), one per output, with the cursor position read from
  the compositor.
- Pause or drop to a low frame rate when the wallpaper is fully covered or on
  battery.
- More elements (candles, crows, moths), and an `IMGS` chunk for
  embedding your own line-art layers.
