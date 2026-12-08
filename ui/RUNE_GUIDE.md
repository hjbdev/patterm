# Patterm Rune UI Guide (`ui/`)

Practical reference for engineers and swarm workers implementing experimental Patterm UI features in `ui/crates/patterm-ui`.

## 1. Local Rune Source (Don't Guess APIs!)
- A read-only reference checkout of `anomalyco/rune` pinned to the exact commit in `ui/Cargo.toml` (`8b7cfb192204c8f63aaacee1f090025c51b13a30`) lives at:
  - **`/home/harry/Dev/rune`**
- Key places to grep before writing code:
  - Element & motion builders: `/home/harry/Dev/rune/crates/rune/src/el/` (`motion.rs`, `layout.rs`, `visual.rs`, `handlers.rs`, `growth.rs`, `scroll.rs`)
  - Kit widgets (`Button`, `Badge`, `Callout`, `TextInput`, `TextArea`, `Markdown`, `DiffView`, menus/modals): `/home/harry/Dev/rune/crates/rune-kit/src/`
  - Motion assertions (`motion_gate`): `/home/harry/Dev/rune/crates/rune/src/motion_gate/`
- Reference Vue implementation in this repo: `resources/js/` (compare visual hierarchy, copy, and protocol calls against the live Vue app).
- Shared protocol types: `crates/patterm-protocol/src/` (reuse directly; never duplicate DTO structs).

## 2. Crate Layout & Ownership Boundaries
Keep work in clean, non-overlapping domain modules so parallel workers don't collide:

```txt
ui/crates/patterm-ui/src/
  theme.rs        — Dark-zinc color tokens (`theme::c()`), `patterm_kit()`, `patterm_markdown_style()`, harness icons
  motion.rs       — Intentional spring & curve presets (`INDICATOR`, `ACCORDION`, `SHEET_ENTER`, `POPOVER_ENTER`, helpers)
  components/     — Shared primitives (`chips`, `rows`, `overlay`) — reuse & extend here rather than copy-pasting styles
  state/
    mod.rs        — `AppState` root, navigation, live event routing, demo fixtures
    types.rs      — Core enums and projected records
    uuid.rs       — RFC 4122 UUID v4 generator (works on Linux & `wasm32`)
    workbench.rs  — `HeldWorkbench` + incremental `WorkbenchPatch`/`KeyedPatch` applier
    conversation.rs — Conversation fetch/subscribe, `patterm:agent:send` (UUID v4), streaming events
    diff.rs       — Worktree diff fetch/mode/scope state
    terminal.rs   — PTY subscription, resize, control claim, input
  views/          — Feature views (`mod.rs`, `sidebar.rs`, `conversation.rs`, `terminal.rs`, `diff.rs`, `figure.rs`, `sign_in.rs`)
  net/            — Native (`tokio-tungstenite`/`reqwest`) & Web (`web-sys` WebSocket/fetch) transport
  terminal/       — v3 binary damage decoder, `fontdue` atlas, WebGPU/WebGL2 `TerminalCompositor`
  history.rs      — Browser History API (`pushState` / `popstate`)
```

When adding a new feature (e.g. Bots, Todos, Scratchpads, History, Settings, Command Palette), add:
- `src/state/<feature>.rs` (implementing methods on `AppState` or a dedicated sub-struct held by `AppState`)
- `src/views/<feature>.rs` (building `El` using `theme::c()`, `motion::*`, and `components::*`)

## 3. Intentional Motion & Spring Rules
Rune animates layout changes and mount/unmount opacity (`0.30s` enter / `0.24s` exit) **by default** on every `on_press` / `on_key` / `on_submit` commit. Without discipline, route swaps look like ghostly overlapping crossfades.

Follow these rules:
1. **Route / screen / tab / session swaps must be instant:**
   - `workspace-card`, `root-mobile`, and `sb-scroll` carry `.instant_changes()`. Keep route-switching containers instant so old and new transcripts never crossfade on top of each other.
2. **Use `motion.rs` springs for deliberate micro-interactions:**
   - **Active indicators:** `.key("...").matched("...").matched_in_place().matched_motion(motion::INDICATOR)` (used on the desktop mode rail indicator).
   - **Accordions / collapsible blocks:** `fold_glide` ONLY runs when the parent column is an animated growth stack (`.animated_changes().growth(GrowthSpec::default())`). Put `motion::apply_accordion(...)` on every collapsible row AND `.animated_changes().growth(GrowthSpec::default())` on nested sub-row columns, and call `tx.keep_on_screen(&hdr_key)` inside `.on_press_tx(...)` so the clicked header stays anchored while folding.
   - **Session / route switches inside animated growth stacks:** Call `tx.instant()` inside `.on_press_tx(...)` on session/project/mobile-back navigation handlers so switching sessions still snaps cleanly without crossfading.
   - **Popovers / dropdowns:** `components::popover_card(...)` (`motion::apply_popover`).
   - **Mobile bottom sheets:** `components::bottom_sheet(...)` (`motion::apply_sheet` + `motion::apply_backdrop`).
   - **Tactile presses:** `.press_scale(0.95..0.97)` on buttons/chips; hover springs are inherited from root `.hover_motion_within(motion::HOVER_ENTER, motion::HOVER_EXIT)`.
3. **Never refetch `/api/workbench` on every `workbench-patch`:**
   - `state/workbench.rs` applies `WorkbenchPatch` incrementally in memory; only resync on epoch change or version gap.

## 4. Known Rune & WebGL2 Pitfalls
- **Colors are linear sRGB:** Always use `rune::color::hex("#...")` or `theme::c().*` or `Color::WHITE.alpha(...)`. Never pass raw hex RGB floats directly to `Color::rgb(...)`.
- **Avoid full-screen `Rgba16Float` offscreen passes on WebGL2:**
  - Do **not** put `.clip_rounded(...)` or `.scroll_edge_fade(...)` on full-screen/workspace cards or scrolling panes containing custom WebGPU slots (`TERM_SLOT`) — they allocate `Rgba16Float` offscreen targets that trigger WebGL2 validation issues and hurt phone performance. Use `.radius(...).continuous_corners().clip_soft(0.0)` instead.
- **Rust 2024 edition:** `gen` is a reserved keyword — don't name variables `gen`.
- **Text wrapping & overflow:** Put `.min_w(0.0)` on flex children that contain `text(...).truncate()`, `wrap()`, `wrap_anywhere()`, or `Markdown`, otherwise flex items refuse to shrink on mobile widths (`390px`).
- **Prompt IDs must be UUIDs:** Always use `crate::state::uuid::new_v4()` for `patterm:agent:send` `message_id` (required by `patterm-host` ACP/Claude harnesses).
- **WASM browser features:** `web-sys` features can be enabled in `ui/crates/patterm-ui/Cargo.toml` offline (already locked in `ui/Cargo.lock`).
- **Custom GPU pipelines:** Any custom `Compositor` pipeline must cache per `wgpu::TextureFormat` (`site.format`), and stay free of `var<immediate>` / storage buffers so it runs on both WebGPU and WebGL2.

## 5. Build, Test, and Visual Verification (Always via `mbx`)
Always run Rust builds through `mbx` (or `cargo` when `/home/harry/.local/share/mbx/bin` is on `PATH`) so compiled dependencies are hard-linked and shared across worktrees:

```sh
# Unit tests (fast)
mbx test --manifest-path ui/Cargo.toml

# Native Linux desktop check/build
mbx check --manifest-path ui/Cargo.toml --bin patterm-ui

# WASM browser check
mbx check --manifest-path ui/Cargo.toml --target wasm32-unknown-unknown

# Full WASM bundle (uses mbx automatically -> ui/target/web/)
bash ui/scripts/build-web.sh
```

### Live Preview & Screenshot Verification
- Serve `ui/target/web` against live Patterm (`127.0.0.1:8787`) on a throwaway port with `ui/dev-proxy.mjs`:
  ```sh
  node ui/dev-proxy.mjs --host 127.0.0.1 --port <port>
  ```
- Capture both desktop (`1280x800`) and mobile (`390x844`) screenshots before and after UI changes and compare against the live Vue app.
- Never touch live `patterm.service`, `~/.local/share/patterm-server`, or Tailscale routes; never use `pkill -f`/`pgrep -f` (kill throwaway servers by PID only).
