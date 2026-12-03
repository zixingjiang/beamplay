# BeamPlay (`bplay`)

> Play your LaTeX Beamer slides like Keynote — crisp dual-screen speaker notes with inline math, native embedded multi-video playback (MP4, WebM, MOV), Preview-style live text highlighting, and uniform Retina PPI rendering.

## Features

- **Uniform Native Retina PPI Rendering**: Dedicated PDFium background worker with sRGB-correct GPU mipmaps & trilinear filtering (`wgpu` / Metal), plus dynamic 1:1 native-PPI thumbnail re-rendering across all Filmstrip heights and Grid sizes (`Small` / `Medium` / `Large` / `X-Large`).
- **Native Beamer Dual-Screen Notes**: Automatically detects `\setbeameroption{show notes on second screen=right}` (and supports direct switching across `Off` / `Right` / `Left` / `Top` / `Bottom`). Extracts clean structured speaker notes with true superscripts, subscripts, italics, bold, and blackboard-bold math rendered in embedded Computer Modern Sans (`CMU Sans` + `NewCM Sans Math`), with one-click toggle between **Text** and raw **PDF** view (`E`).
- **In-Slide Concurrent Multi-Video Playback (`libmpv`)**: Supports `\usepackage{multimedia}`, `\href{run:...}`, and `/Screen` annotations for **MP4, WebM, MOV, MKV**. Multiple videos on the same slide play simultaneously from shared GPU textures feeding both Audience and Presenter screens — with Presenter-only translucent hover controls directly over each video (play/pause, scrub bar, direct-select speed popover `0.5x–3.0x`, loop, mute-by-default & inline volume slider).
- **Keynote-Style Presenter Console**:
  - Clean 3-zone top toolbar with floating center tool island (**Cursor** with macOS Preview-style sky-blue text selection & live audience highlight, **Laser**, **Pen**, **Highlighter**, **Eraser**).
  - Resizable Slide / Speaker Notes vertical splitter and bottom persistent **Filmstrip** with left golden-ratio (`38.2%`) active-slide anchoring.
  - Cardless **Slide Overview Grid** with 4 selectable thumbnail densities (`Small` / `Medium` / `Large` / `X-Large`).
  - Full internal Beamer hyperlink & external URI navigation, elapsed timer & wall clock, Blackout / Whiteout, and one-key display swap.

## Prerequisites

- **Rust** (`cargo`)
- **PDFium**: Run `./scripts/fetch-pdfium.sh` (downloads the prebuilt `libpdfium` binary into `libs/pdfium/`).
- **libmpv**:
  - macOS: `brew install mpv`
  - Linux (Debian/Ubuntu): `sudo apt install libmpv2`

## Build & Run

```bash
./scripts/fetch-pdfium.sh
cargo build --release

# Launch the bundled interactive demo (8 slides: math notes, live highlight/ink, MP4 & WebM multi-video)
./target/release/bplay demo/slides.pdf

# Launch your own Beamer slides with auto-detected notes
./target/release/bplay path/to/slides.pdf

# Force notes layout or start on a specific slide
./target/release/bplay slides.pdf --notes right --page 5

# Audience window only (no presenter console)
./target/release/bplay slides.pdf --single

# Headless diagnostics (PDFium, notes extraction, links, videos, libmpv)
./target/release/bplay --inspect slides.pdf
```

## Shortcuts

| Key | Action |
| :--- | :--- |
| `→` / `↓` / `Space` / `Enter` / `PgDn` / `J` | Next slide |
| `←` / `↑` / `Backspace` / `PgUp` / `K` | Previous slide |
| `Home` / `End` | First / Last slide |
| `V` / `Shift+V` | Play/Pause focused video / All videos on slide |
| `[` / `]` | Seek focused video -5s / +5s |
| `-` / `=` | Step focused video playback speed |
| `M` / `O` | Mute / Loop focused video |
| `N` / `E` | Cycle notes layout / Toggle Notes Text vs PDF |
| `F` / `S` | Toggle Audience fullscreen / Swap monitors |
| `L` / `P` / `A` / `X` | Laser / Pen / Highlighter / Eraser |
| `Z` / `C` | Undo last stroke / Clear drawings & text highlights |
| `B` / `W` | Blackout / Whiteout audience screen |
| `G` | Toggle slide overview grid |
| `T` / `R` | Pause / Reset timer |
| `H` / `?` | Shortcut cheat sheet |
| `Esc` / `Q` | Return to Cursor / Close overlay / Quit |
