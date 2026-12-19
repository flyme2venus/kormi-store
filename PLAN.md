# kormi-store — architecture and working agreement

Kormi Store (`kormi-store`) is a Windows rewrite of Komi Store (Rust + CPUI 0.4.0, CPU-rendered, no JVM/GPU).

## Workspace layout (development checkout)

- `kormi-store/` — this workspace (GPL-3.0-or-later), members `crates/*`:
  - `crates/winc-*` — vendored, pruned subsets of Winc crates (path deps, standalone Cargo.toml).
  - `crates/kormi-core` — API clients, data models, local store, Windows install/registry logic. No UI deps.
  - `crates/kormi-store` — binary `kormi-store`, cpui 0.4.0 UI.
- `kormi-store/PLAN.md` (this file), `kormi-store/docs/` — specs.

## Decisions

- Dependencies: `cpui = "=0.4.0"`, `cpui-render = "=0.4.0"` from crates.io (matches Winc's `cpui-render 0.4.0`,
  so `winc-typeset`'s `cpui_render::Frame` types unify with CPUI's `App::paint(tag, frame, rect)` / `ui.custom_area`).
- Markdown rendering (Plan A): use vendored `winc-preview` (pulldown-cmark parser, image/SVG decode)
  + `winc-typeset` (Block -> LaidBlock{items: Vec<Item>}). Draw `Item`s in `App::paint` with `cpui_render::Frame`
  primitives inside a `ui.custom_area(tag, ...)`. We write our own simple draw + hit-test glue (no editor).
- Winc vendored crates are GPL-3.0-or-later: keep LICENSE/NOTICE, do not copy GPL code into `komi-store/`.
- State/UI: immediate mode. Keep app state in one `App` struct; background work runs on threads and returns
  results over `std::sync::mpsc` channels, then calls `Waker::wake()`. Poll channels in `App::update`
  (or at the top of `ui`) and mutate state.
- Storage: `%LOCALAPPDATA%\Kormi-Store-Rust\` (settings.json, favourites.json, cache/). Plain JSON via serde
  for MVP (no native DB dependency). Tokens: Windows DPAPI via `windows-sys` (later) or skip auth in MVP.
- Language: UI strings in `crates/kormi-store/src/i18n.rs`; zh-CN and en first (upstream komi-store has 14 locales; port more later).
- Theme: Manga personality (light + dark) from komi-store `core/presentation/.../personality/manga/*`.
- Fonts: system fonts by default (keep binary small); optional bundled font later.

## Rules for subagents

- Only edit files inside your assigned directory/scope in `kormi-store/`. Never touch `winc/`, `cpui/`, `komi-store/`.
- Prefer reading upstream source/docs instead of guessing cpui or komi APIs:
  - cpui docs: `cpui/docs/*.md`; examples: `cpui/crates/cpui/examples/*.rs`; API: `cpui/crates/cpui/src/`.
  - komi API/contracts: `komi-store/docs/agents/*.md`; code: `komi-store/core/**`, `komi-store/feature/**`.
- Verify your work: `cargo check`/`cargo test` (workdir `kormi-store`), fix all errors you introduced.
  Do not leave TODO stubs for core paths you were asked to implement.
- Keep code idiomatic, minimal, no dead speculative abstractions. Report back: what changed, how verified,
  open questions/blockers, and exact file paths.
