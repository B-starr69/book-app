# book-app

A desktop reader for web novels and EPUBs, written in Rust with [iced](https://iced.rs).

> Work in progress: expect rough edges.

## Features

- **Web novels** from configurable sources (JavaScript source scripts, importable from a GitHub repo)
- **EPUB** import with chapter navigation
- **Library** with per-chapter reading progress, saved on chapter change and on exit
- **Text-to-speech** read-aloud, either on-device (Kokoro) or cloud (Edge TTS), with the next
  paragraph synthesized ahead of time so playback has no gaps
- **Reading assistant** that runs on-device (llama.cpp, Gemma 3 4B by default): chapter
  summaries, story so far, characters, and Q&A, using only chapters up to where you are.
  Characters it has noted are underlined in the text; click one for their summary so far.
  In a series, characters noted in earlier volumes carry over (never from later ones).
  Every chapter gets notes (a summary and its characters) and everything else is built from
  them: Story, Characters and Ask first read any chapter that still needs notes. Entries that
  aren't people are filtered out against the chapter text, and "Not a character" hides the rest.
  GPU offload through Vulkan is on by default (build deps: `vulkan-loader-devel`,
  `vulkan-headers`, `glslc`, `spirv-headers-devel`; build CPU-only with
  `--no-default-features --features book-core/local-ai`). Can also use any
  OpenAI-compatible cloud provider; API keys are kept in the system keyring

- **Chapter translation** by the reading assistant (automatic per book, a chapter ahead): it reads the chapter, keeps a per-language
  glossary of names (with genders), then translates with the story so far. Optional offline NLLB
  drafts for the on-device assistant: build with `--features book-iced/local-mt` (needs cmake;
  the NLLB weights are CC-BY-NC, non-commercial). Without it, every assistant translates directly

## Reader shortcuts

| Key                         | Action                                      |
| --------------------------- | ------------------------------------------- |
| `←` / `→`                   | Previous / next chapter                     |
| `↑` / `↓`                   | Scroll a little                             |
| `Space` / `Shift+Space`     | Page down / up (also `PgDn` / `PgUp`)       |
| `Home` / `End`              | Start / end of the chapter                  |
| `+` / `-`                   | Text size (also the `A−` / `A+` buttons)    |
| `Esc`                       | Close the open panel, then leave the reader |

## Layout

| Crate       | Purpose                                                              |
| ----------- | -------------------------------------------------------------------- |
| `book-core` | Models, libSQL database, source fetching/parsing, EPUB & file storage |
| `book-iced` | The iced UI (`src/app/` holds one module per tab, plus reader & TTS) |

## Running

```sh
cargo run -p book-iced --release
cargo test --workspace
```

App data (database, downloaded chapters, covers) lives in `~/.local/share/book-app` on Linux
(the platform data directory elsewhere).

### Per platform

| Platform | Command | Notes |
| -------- | ------- | ----- |
| Linux    | `cargo run -p book-iced --release` | Vulkan GPU by default; links with `lld` (see `.cargo/config.toml`) |
| macOS    | `cargo run -p book-iced --release --no-default-features --features local-ai,local-tts` | llama.cpp uses Metal automatically |
| Windows  | `cargo run -p book-iced --release --no-default-features --features local-ai,local-tts` | add `vulkan` with the Vulkan SDK installed |
| Any, no C++ toolchain | `cargo run -p book-iced --release --no-default-features` | cloud assistant and Edge TTS only |

Features: `local-ai` (on-device assistant), `vulkan` (GPU, implies `local-ai`), `local-tts`
(offline voices), `local-mt` (NLLB drafts). Without `local-ai` the assistant defaults to Cloud.

On Linux, install `packaging/io.github.bookapp.NovelReader.desktop` to
`~/.local/share/applications/` and `book-iced/assets/icon.png` as
`~/.local/share/icons/hicolor/256x256/apps/io.github.bookapp.NovelReader.png` so Wayland
desktops show the app icon (they take it from the launcher, not the window).

Tests that hit live sites are ignored by default: `cargo test --workspace -- --ignored`.

### Prebuilt Windows and macOS builds

Every push to `main` builds Windows (x64) and macOS (Apple Silicon) with the on-device
assistant and offline voices (`.github/workflows/build.yml`); the assistant uses the GPU
through Vulkan on Windows (needs a GPU driver with Vulkan, which current NVIDIA, AMD and
Intel drivers include) and Metal on macOS. Download the zip from the run's
**Artifacts** on the Actions tab and keep the executable next to its `.dll` / `.dylib` files.
The builds aren't signed: on Windows choose "More info → Run anyway"; on macOS run
`xattr -dr com.apple.quarantine <folder>` once, or right-click the app and choose Open.
