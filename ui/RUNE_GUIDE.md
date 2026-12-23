# Patterm Rune UI Guide (`ui/`)

Practical reference for engineers and swarm workers implementing experimental Patterm UI features in `ui/crates/patterm-ui`.

## 1. Local Rune Source (Don't Guess APIs!)
- Use the checkout matching the revision in `ui/Cargo.toml`. After resolving dependencies, find it under `~/.cargo/git/checkouts/rune-*/116a53a/`. Check the revision of any separate clone before relying on its APIs.
- Key places to grep before writing code:
  - Element & motion builders: `crates/rune/src/el/` (`motion.rs`, `layout.rs`, `visual.rs`, `handlers.rs`, `growth.rs`, `scroll.rs`)
  - Kit widgets (`Button`, `Badge`, `Callout`, `TextInput`, `TextArea`, `Markdown`, `DiffView`, menus/modals): `crates/rune-kit/src/`
  - Motion assertions (`motion_gate`): `crates/rune/src/motion_gate/`
- Reference Vue implementation in this repo: `resources/js/` (compare visual hierarchy, copy, and protocol calls against the live Vue app).
- Shared protocol types: `crates/patterm-protocol/src/` (reuse directly; never duplicate DTO structs).

## 2. Crate Layout & Ownership Boundaries
Keep work in clean, non-overlapping domain modules so parallel workers don't collide:

```txt
ui/crates/patterm-ui/src/
  ds/             — Dark-zinc color tokens (`ds::c()`), `patterm_kit()`, `patterm_markdown_style()`, harness icons
  motion.rs       — Intentional spring & curve presets (`INDICATOR`, `ACCORDION`, `SHEET_ENTER`, `POPOVER_ENTER`, helpers)
  components/     — Shared Patterm design-system primitives wrapping `rune_kit` (`select`, `modal`, `forms`, `chips`, `rows`, `overlay`, `status`), with no use of `state/` or `views/` — views MUST compose these rather than hand-rolling raw widgets
  state/
    mod.rs        — `AppState` root, navigation, live event routing, demo fixtures
    types.rs      — Core enums and projected records
    uuid.rs       — RFC 4122 UUID v4 generator (works on Linux & `wasm32`)
    workbench.rs  — `HeldWorkbench` + incremental `WorkbenchPatch`/`KeyedPatch` applier
    conversation.rs — Conversation fetch/subscribe, `patterm:agent:send` (UUID v4), streaming events
    diff.rs       — Worktree diff fetch/mode/scope state
    terminal.rs   — PTY subscription, resize, control claim, input
    tiling.rs     — Panels pinned beside a conversation: layout, drags, keys, saving. Code in `terminal.rs` acts on the selected terminal; reach a pinned one with `AppState::on_terminal`
  views/          — Feature views (`mod.rs`, `sidebar.rs`, `conversation.rs`, `terminal.rs`, `diff.rs`, `figure.rs`, `sign_in.rs`)
  net/            — Native (`tokio-tungstenite`/`reqwest`) & Web (`web-sys` WebSocket/fetch) transport
  terminal/       — v3 binary damage decoder, `fontdue` atlas, WebGPU/WebGL2 `TerminalCompositor`. `screen.rs` holds the screens outside `AppState`: the transport writes frames to `TerminalFeeds` and wakes the app, and the compositor draws from there
  history.rs      — Browser History API (`pushState` / `popstate`)
```

When adding a new feature (e.g. Bots, Todos, Scratchpads, History, Settings, Command Palette), add:
- `src/state/<feature>.rs` (implementing methods on `AppState` or a dedicated sub-struct held by `AppState`)
- `src/views/<feature>.rs` (building `El` using `ds::c()`, `motion::*`, and `components::*`)

## 3. Intentional Motion & Spring Rules
Rune animates layout changes and mount/unmount opacity (`0.30s` enter / `0.24s` exit) **by default** on every `on_press` / `on_key` / `on_submit` commit. Without discipline, route swaps look like ghostly overlapping crossfades.

Follow these rules:
1. **Route / screen / tab / session swaps must be instant:**
   - `workspace-card`, `root-mobile`, and `sb-scroll` carry `.instant_changes()`. Keep route-switching containers instant so old and new transcripts never crossfade on top of each other.
2. **Use `motion.rs` springs for deliberate micro-interactions:**
   - **Active indicators:** `.key("...").matched("...").matched_in_place().matched_motion(motion::INDICATOR)` (used on the desktop mode rail indicator).
   - **Accordions / collapsible blocks:** `fold_glide` ONLY runs when the parent column is an animated growth stack (`.animated_changes().growth(GrowthSpec::default())`). Put `motion::apply_accordion(...)` on every collapsible row AND `.animated_changes().growth(GrowthSpec::default())` on nested sub-row columns, and call `tx.keep_on_screen(&hdr_key)` inside `.on_press_tx(...)` so the clicked header stays anchored while folding.
   - **Session / route switches inside animated growth stacks:** Call `tx.instant()` inside `.on_press_tx(...)` on session/project/mobile-back navigation handlers so switching sessions still snaps cleanly without crossfading.
   - **Selects, comboboxes, and inline mention/command popups:** **NEVER** hand-roll option dropdowns with `components::popover_card`! Always use `components::searchable_select` (`rune_kit::Combobox`, for >6 options or searchable lists like Models/Projects/Worktrees), `components::inline_select` (`rune_kit::Select`, for small option sets like Reasoning/Agent), or `components::mention_popup` (`rune_kit::PopupList` paired with `TextArea::on_key_preview`, triggered inline by typing `@`/`/` rather than a dedicated button). Mount all overlays into the root `layer: &mut Vec<El>` wrapped via `rune_kit::root(root, layer)` in `views/mod.rs` so they escape `clip_soft`, clamp to the viewport, scroll cleanly, and keep full keyboard support (`Up`/`Down`/`Enter`/`Escape`, search, focus return).
   - **Dialogs & confirmations:** Use `components::modal_dialog` and `components::confirm_dialog` (`rune_kit::Dialog`) mounted into root `layer` — gives focus trap, Escape/outside dismissal, focus return, and viewport-clamped height automatically.
   - **Form controls & tab bars:** Use `components::forms::{primary_button, secondary_button, ghost_button, danger_button, checkbox, switch, segmented, segmented_scrolling, segmented_tabs}` (`rune_kit::{Button, Checkbox, Switch, SegmentedControl}`) instead of hand-rolled clickable rows.
   - **Chat transcripts:** Both Agent Conversations and Bots compose `views::transcript::render_grouped` (one shared implementation of tool grouping, `fold_glide`, reasoning blocks, copy buttons, optimistic Pending/Failed + Retry bubbles, and streaming Markdown).
   - **Non-select popovers (e.g. notification tray):** `components::popover_card(...)` (`motion::apply_popover`) with an explicit bounded `max_h` + `ScrollSpec::default()`.
   - **Mobile bottom sheets:** `components::bottom_sheet(...)` (`motion::apply_sheet` + `motion::apply_backdrop`).
   - **Tactile presses:** `.press_scale(0.95..0.97)` on buttons/chips; hover springs are inherited from root `.hover_motion_within(motion::HOVER_ENTER, motion::HOVER_EXIT)`.
3. **Never refetch `/api/workbench` on every `workbench-patch`:**
   - `state/workbench.rs` applies `WorkbenchPatch` incrementally in memory; only resync on epoch change or version gap.
4. **Hard separation between `AppState::live()` and `AppState::demo()`:**
   - Live browser (`start()`) and desktop (`run_native()`) sessions ALWAYS boot `AppState::live()` (100% empty connecting state — zero demo fixtures ever instantiated).
   - `AppState::demo()` is reserved strictly for `--snap`, `--demo`, and tests. Any new demo-seeded field must also be wiped in `AppState::clear_demo_state_for_live()`.

## 4. Known Rune & WebGL2 Pitfalls
- **Colors are linear sRGB:** Always use `rune::color::hex("#...")` or `ds::c().*` or `Color::WHITE.alpha(...)`. Never pass raw hex RGB floats directly to `Color::rgb(...)`.
- **Avoid full-screen `Rgba16Float` offscreen passes on WebGL2:**
  - Do **not** put `.clip_rounded(...)` or `.scroll_edge_fade(...)` on full-screen/workspace cards or scrolling panes containing custom WebGPU slots (`TERM_SLOT`) — they allocate `Rgba16Float` offscreen targets that trigger WebGL2 validation issues and hurt phone performance. Use `.radius(...).continuous_corners().clip_soft(0.0)` instead.
  - On `rune_kit` overlay primitives (`Combobox`, `Select`, `PopupList`, `Popover`), always pass `.surface_fill(c.popover).backdrop_blur(0.0)` so Rune does not allocate blurred backdrop passes on WebGL2.
- **Rust 2024 edition:** `gen` is a reserved keyword — don't name variables `gen`.
- **Text wrapping & overflow:** Put `.min_w(0.0)` on flex children that contain `text(...).truncate()`, `wrap()`, `wrap_anywhere()`, or `Markdown`, otherwise flex items refuse to shrink on mobile widths (`390px`).
- **Prompt IDs must be UUIDs:** Always use `crate::state::uuid::new_v4()` for `patterm:agent:send` `message_id` (required by `patterm-host` ACP/Claude harnesses).
- **WASM browser features:** `web-sys` features can be enabled in `ui/crates/patterm-ui/Cargo.toml` offline (already locked in `ui/Cargo.lock`).
- **Custom GPU pipelines:** Any custom `Compositor` pipeline must cache per `wgpu::TextureFormat` (`site.format`), and stay free of `var<immediate>` / storage buffers so it runs on both WebGPU and WebGL2.

## 5. Build, Test, and Visual Verification (Always via `mbx`)
Always run Rust builds through `mbx` (or `cargo` when `/home/harry/.local/share/mbx/bin` is on `PATH`) so compiled dependencies are hard-linked and shared across worktrees:

```sh
# Unit tests + Rune Runtime layout/keyboard/hydration verification suite (fast, mandatory)
mbx test --manifest-path ui/Cargo.toml

# Native Linux desktop check/build
mbx check --manifest-path ui/Cargo.toml --bin patterm-ui

# WASM browser check
mbx check --manifest-path ui/Cargo.toml --target wasm32-unknown-unknown

# Full WASM bundle (uses mbx automatically -> ui/target/web/)
bash ui/scripts/build-web.sh
```

### Mandatory Automated UI Verification (`views::verification`)
- `views/mod.rs` contains an inline `#[cfg(test)] mod verification` suite driving real `rune::Runtime` frames at both desktop (`1280x800`) and phone (`390x844`) viewports.
- Whenever you add a new overlay, selector, sheet, or demo-seeded state field, add a `Runtime` invariant test covering:
  1. **Viewport bounds & stress height** (e.g. 35–50 options staying inside `0..vw` × `0..vh` with bounded height).
  2. **Keyboard navigation & dismissal** (`Up`/`Down`, search filter if applicable, `Enter`, `Escape`).
  3. **Zero demo-state leak on live hydration** (`clear_demo_state_for_live`).
- **Safety:** Never fire real model requests or send write/mutation calls (`patterm:agent:send`, `POST`/`PUT`/`PATCH`/`DELETE`) against the live Patterm server during verification.

### Offline Headless Snapshots & Live Preview
- Render deterministic offline scenes directly with the native binary (zero network, zero live mutations):
  ```sh
  mbx run --manifest-path ui/Cargo.toml --bin patterm-ui -- --scene desktop --size 1280x800 --snap /tmp/rune-desktop.png
  ```
- Inspect rendered PNGs (desktop `1280x800` and mobile `390x844`) for any visual change before reporting.
- Live read-only preview serves `ui/target/web` against live Patterm (`127.0.0.1:8787`) on a throwaway port with `ui/dev-proxy.mjs`:
  ```sh
  node ui/dev-proxy.mjs --host 127.0.0.1 --port <port>
  ```
- Never touch live `patterm.service`, `~/.local/share/patterm-server`, or Tailscale routes; never use `pkill -f`/`pgrep -f` (kill throwaway servers by PID only).
