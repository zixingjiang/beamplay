# BeamPlay (`bplay`)

![BeamPlay Presenter](assets/teaser.png)

BeamPlay (`bplay`) is a presenter for LaTeX [Beamer](https://www.overleaf.com/learn/latex/Beamer), offering:

- **Dual-screen presenter console** with slide filmstrip, overview grid, timer, and blackout/whiteout.
- **Speaker notes** via `pgfpages` (`show notes on second screen`), with math-aware text view and raw PDF toggle.
- **In-place video playback** via `multimedia` (`\movie`) and `\href{run:...}` (powered by `libmpv`, supporting concurrent MP4/WebM/MOV playback).
- **Live annotations** including text selection highlight, laser pointer, pen, highlighter, and eraser.
- **Clickable links** for internal Beamer navigation and external URLs.


## Prerequisites

- **Rust** (`cargo`)
- **PDFium**: run `./scripts/fetch-pdfium.sh` to download `libpdfium` into `libs/pdfium/`
- **libmpv**: `brew install mpv` (macOS) or `sudo apt install libmpv2` (Debian/Ubuntu)

## Build & Run

```bash
./scripts/fetch-pdfium.sh
cargo build --release

# Run the bundled demo slides
./target/release/bplay demo/slides.pdf

# Run your own slides (auto-detects dual-screen Beamer notes)
./target/release/bplay path/to/slides.pdf

# Common options
./target/release/bplay slides.pdf --notes right --page 5
./target/release/bplay slides.pdf --single     # Audience window only
./target/release/bplay --inspect slides.pdf    # Headless diagnostics
```

## Shortcuts

| Key | Action |
| :--- | :--- |
| `→` / `↓` / `Space` / `Enter` / `PgDn` / `J` | Next slide |
| `←` / `↑` / `Backspace` / `PgUp` / `K` | Previous slide |
| `Home` / `End` | First / last slide |
| `V` / `Shift+V` | Play/pause focused video / all videos |
| `[` / `]` | Seek video -5s / +5s |
| `-` / `=` | Step playback speed |
| `M` / `O` | Mute / loop video |
| `N` / `E` | Cycle notes layout / toggle Text vs PDF notes |
| `F` / `S` | Audience fullscreen / swap monitors |
| `L` / `P` / `A` / `X` | Laser / pen / highlighter / eraser |
| `Z` / `C` | Undo stroke / clear annotations & highlights |
| `B` / `W` | Blackout / whiteout |
| `G` | Overview grid |
| `T` / `R` | Pause / reset timer |
| `H` / `?` | Shortcut cheat sheet |
| `Esc` / `Q` | Cursor mode / close overlay / quit |

## Contributing

This project is 100% vibe-coded. This repository is simply the result of describing the Beamer presenter I wanted to AI. I have no prior Rust experience. Because of that, I may not be competent enough to handle issues or review pull requests, but you are very welcome to take the code and make it your own.

This repository is licensed under the MIT License.
