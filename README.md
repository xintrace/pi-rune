<h3 align="center">pi-rune</h3>

<p align="center">
  A native Rust desktop client for the <a href="https://github.com/earendil-works/pi">Pi</a> coding agent, built on <a href="https://github.com/anomalyco/rune">Rune</a>.<br>
  No Electron, no Chromium. macOS, Windows, and Linux — plus the same app in the browser over WebGPU.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/engine-Rune-242424?style=flat-square&labelColor=161616" alt="Engine: Rune" height="20">
  <img src="https://img.shields.io/badge/backends-Metal%20%C2%B7%20DX12%20%C2%B7%20Vulkan%20%C2%B7%20WebGPU-242424?style=flat-square&labelColor=161616" alt="Backends: Metal, DX12, Vulkan, WebGPU" height="20">
</p>

<p align="center">
  <picture>
    <source srcset="docs/assets/app-hero-dark.png" media="(prefers-color-scheme: dark)">
    <source srcset="docs/assets/app-hero-light.png" media="(prefers-color-scheme: light)">
    <img src="docs/assets/app-hero-light.png" alt="pi-rune session with native GPU generative UI, vector flowchart, and split diff review" width="100%">
  </picture>
</p>

## Requirements

- macOS (Apple Silicon or Intel), Windows, or Linux.
- Rust `1.99.1` (pinned by `rust-toolchain.toml`; `rustup` installs it on first build).
- No separate Pi installation for the bundled app: `pi-app.sh` stages the pinned Pi `1.11.0`
  runtime inside the app. Running `pi-bridge` directly still uses `PI_BIN` or `pi` on `PATH`.

## Build and run

```sh
git clone git@github.com:xintrace/pi-rune.git
cd pi-rune

# Whole app: builds opencode-desktop + pi-bridge, installs ~/Applications/pi-rune.app, launches it.
apps/desktop/scripts/pi-app.sh
```

`pi-app.sh` is the one command that produces a working app: it embeds the built-in plugins, bundles
the desktop and bridge binaries plus the pinned Pi runtime into `pi-rune.app`, and starts
`pi-bridge` on port `4097` before the window opens.
Build logs go to `~/Library/Logs/pi-rune-bridge.log`.

To iterate without reinstalling the bundle:

```sh
scripts/dev-fast.sh          # cargo run, no bundle; Psychoscript JS plugins hot-reload
```

`scripts/dev-fast.sh` runs the desktop against a server you start yourself, which is handy when you
want `pi-bridge` and the UI in separate terminals:

```sh
cargo build -p pi-bridge && ./target/debug/pi-bridge --port 4097 --dir ~/.pi/desktop-workspace
cargo run -p opencode-desktop -- --server http://127.0.0.1:4097 --live
```

> `pi-bridge` translates Pi's RPC into the HTTP/SSE protocol the UI speaks. Point it at a
> different Pi home with `PI_CODING_AGENT_DIR`, and at a different workspace with `--dir`.

## What's inside

<p align="center">
  <img src="docs/assets/showcase-terminal.png" alt="Side tabs, session timeline, and Ghostty-VT terminal pane" width="49%">
  <img src="docs/assets/showcase-diagram.png" alt="Native GPU vector sequence diagram in light mode" width="49%">
</p>
<p align="center">
  <img src="docs/assets/showcase-appearance.png" alt="Settings Appearance showing Windfoil GPU outline text rendering" width="49%">
  <img src="docs/assets/showcase-egg.png" alt="New-session wordmark Easter egg: 800-pin 3D GPU board and lodger" width="49%">
</p>

- **Windfoil GPU text.** Draws each glyph's exact coverage directly from its vector outline on the GPU, so text stays sharp while zooming or moving.
- **Zero Chromium at startup.** The built-in browser pane (`⌃⌘B` / `Ctrl+Alt+B`) fetches an isolated CEF sidecar (`apps/browser-engine`) lazily on demand. If you never open it, you never pay for it.
- **Real native engines.** **Ghostty-VT** (`libghostty-vt`) terminal tabs, virtualized syntax-highlighted code and split diffs (`opencode-code-view`), native GPU ```` ```ui ```` generative UI and vector diagrams (`rune-parts`), lazy-downloaded Word/Excel/PowerPoint previews (`apps/office-engine` + `office-protocol`), local **Hex** voice dictation (`hex-client`), crash-safe SQLite with an mmap draft journal (`opencode-storage`), and 64 locales with RTL.
- **0 ms UI iteration.** Built-in Psychoscript JS plugins (`plugins/*`) reload live in place with `--plugin-hot` without touching `rustc`.
- **Headless eyes, zero tests.** By policy, this workspace (`apps/desktop`) has no automated tests or mocks (*"Application code is truth"*, see [AGENTS.md](AGENTS.md)). The binary renders any scene or 111-story playground view offscreen to PNG (`--snap`), dumps its live element tree (`--tree`), and replays scripted input (`--script`).
- **Weird things built right in.** Pull on the final `e` of the wordmark on a new-session tab — something lives inside it, and pulling it out pops the letters into an 800-pin 3D GPU board and Brick Breaker with synthesized sound (`features/egg`). Press `⌘⇧⌥R` (`Dev › Rewind`) to enable Rewind recording (off by default), then press it again to freeze the last minute of layout frames and scrub a glitch frame by frame.

## Run from source

Run all `cargo` and `scripts/*` commands below from the repository root:

```sh
cargo run -p opencode-desktop -- --live
```

For fast local iteration (skips debuginfo, Office fonts, and standalone story modules, and enables Psychoscript JS `--plugin-hot` live reload):

```sh
scripts/dev-fast.sh          # macOS / Linux
pwsh scripts/dev-fast.ps1    # Windows
```

To scaffold a new Psychoscript JS plugin (`plugins/<id>/`) or decoupled Rust feature crate (`features/<id>/`), run `scripts/new-feature.sh` (or `pwsh scripts/new-feature.ps1`). See [docs/fast-builds.md](docs/fast-builds.md) for profiles, `sccache`, and fast linkers, and [`crates/opencode-plugin-spec/docs/writing-a-plugin.md`](crates/opencode-plugin-spec/docs/writing-a-plugin.md) for the plugin guide.

### Other targets

| Target | Command |
| --- | --- |
| **Standalone `session-view` playground** (no server) | `cargo run -p session-view --example read_only` |
| **Local macOS `.app`** (`~/Applications/pi-rune.app`) | `apps/desktop/scripts/dev.sh` (or `--release`) |
| **Browser `wasm32`/WebGPU** (`apps/web`) | `pwsh scripts/web.ps1` |

> **Release builds:** `--profile release` is what ships — fat LTO, one codegen unit, plus the PGO profiles in `apps/desktop/pgo/` via `pwsh apps/desktop/scripts/release.ps1` (Windows x64) and `apps/desktop/scripts/build-app.sh` (Apple Silicon macOS). A plain `cargo build --release` omits the PGO profile and takes 25–60 minutes and ~10 GB RAM for one `rustc`. Use `--profile release-quick` or `--profile release-thin` for fast optimized iteration ([docs/fast-builds.md](docs/fast-builds.md)).

## Architecture

Organized by **progressive disclosure** across four tiers: start at Tier 1 and step down only when a feature needs lower-level metal. Full crate inventory, dependency graph, and wiring guide live in [ARCHITECTURE.md](ARCHITECTURE.md).

<p align="center">
  <picture>
    <source srcset="docs/assets/architecture-dark.svg" media="(prefers-color-scheme: dark)">
    <source srcset="docs/assets/architecture-light.svg" media="(prefers-color-scheme: light)">
    <img src="docs/assets/architecture-light.svg" alt="pi-rune four-tier progressive disclosure architecture" width="100%">
  </picture>
</p>

| Tier | Path | Purpose |
| --- | --- | --- |
| **Tier 1** | `plugins/*` | Built-in Psychoscript JS plugins (panels, dialogs, commands, server sources); hot-reloads without touching Rust |
| **Tier 2** | `features/*` | Decoupled Rust feature crates (`opencode-feature-*`) with zero cross-feature deps and non-generic `&mut dyn *Host` boundaries |
| **Tier 3** | `crates/*` | Shell kernel (`opencode-kernel`), UI foundation (`opencode-ui`), headless runtime (`opencode-runtime`), platform/storage/search/i18n/plugin-runtime libraries, and embeddable crates (`session-view`, `opencode-code-view`, `opencode-kit`, `rune-parts`, `terminal`, `browser-pane`, `office-preview`, `project-icon`, `hex-client`, `otlp-lite`) |
| **Tier 4** | `apps/*` | Host shells and packaging: `apps/desktop` (`opencode-desktop` lib + native bin), `apps/web` (`opencode-web` wasm32/WebGPU), `apps/installer` (`opencode-rune-setup`), and `apps/browser-engine` (on-demand CEF sidecar, excluded from workspace) |

<details>
<summary><strong>Embedding <code>session-view</code> in another Rune app</strong></summary>

<br>

Add git dependencies from this repository pinned to a commit rev matching your `anomalyco/rune` pin (Cargo resolves workspace crates in `crates/*` by package name):

```toml
opencode-kit = { git = "https://github.com/xintrace/pi-rune", rev = "<rev>" }
session-view = { git = "https://github.com/xintrace/pi-rune", rev = "<rev>" }
```

Hold a `session_view::ViewState` on your app state (calling `view.setup(waker, headless)` during setup), implement `session_view::TimelineHost` (using `session_view::delegate_view_state!` for the state accessors), drive `session_view::poll(s, now, tx)` each frame, and render `session_view::read_only(s, p, id, transcript)` or `session_view::timeline_area(s, p, id, transcript, pills, header)` alongside `session_view::overlays(s, p, cx)`. See [`crates/session-view/examples/read_only.rs`](crates/session-view/examples/read_only.rs) for a complete minimal host.

</details>

## Checks

This workspace (`apps/desktop`) has no automated tests (see [AGENTS.md](AGENTS.md)). Verify changes by running the app and the cheap pre-push guardrails (architecture layers, file size, folder shape, dialog sizes, and generated tables; rules in [ARCHITECTURE.md](ARCHITECTURE.md)):

```sh
scripts/guardrails.sh          # macOS / Linux / Git Bash
pwsh scripts/guardrails.ps1    # Windows PowerShell
```

Run `scripts/clippy.sh` separately for workspace-wide `-D warnings` checks across feature sets.
