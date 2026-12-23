//! Decoder and grid state for `patterm-terminal` binary v2/v3 snapshot and damage frames.

pub const FLAG_INVERSE: u16 = 1 << 0;
pub const FLAG_BOLD: u16 = 1 << 1;
pub const FLAG_ITALIC: u16 = 1 << 2;
pub const FLAG_UNDERLINE: u16 = 1 << 3;
pub const FLAG_WIDE: u16 = 1 << 5;
pub const FLAG_WIDE_SPACER: u16 = 1 << 6;
pub const FLAG_DIM: u16 = 1 << 7;
pub const FLAG_HIDDEN: u16 = 1 << 8;
pub const FLAG_LEADING_WIDE_SPACER: u16 = 1 << 10;

pub const DEFAULT_FG: u32 = 0xfafafa;
pub const DEFAULT_BG: u32 = 0x151515;
pub const MUTED_FG: u32 = 0xa1a1aa;

const ANSI_16: [u32; 16] = [
    0x18181b, 0xef4444, 0x22c55e, 0xeab308, 0x3b82f6, 0xd946ef, 0x06b6d4, 0xe4e4e7, 0x71717a,
    0xf87171, 0x4ade80, 0xfacc15, 0x60a5fa, 0xe879f9, 0x22d3ee, 0xfafafa,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TermCursorShape {
    Block,
    Beam,
    Underline,
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TermCursor {
    pub col: u16,
    pub row: u16,
    pub visible: bool,
    pub shape: TermCursorShape,
}

impl Default for TermCursor {
    fn default() -> Self {
        Self {
            col: 0,
            row: 0,
            visible: true,
            shape: TermCursorShape::Block,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TermCell {
    pub ch: char,
    pub flags: u16,
    pub fg: u32,
    pub bg: u32,
    pub hyperlink: Option<String>,
}

impl Default for TermCell {
    fn default() -> Self {
        Self {
            ch: ' ',
            flags: 0,
            fg: DEFAULT_FG,
            bg: DEFAULT_BG,
            hyperlink: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedRun {
    pub row: u16,
    pub start_col: u16,
    pub cells: Vec<TermCell>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedFrame {
    pub process_id: String,
    pub is_snapshot: bool,
    pub frame_seq: u32,
    pub epoch: u32,
    pub resize_seq: u32,
    pub cols: u16,
    pub rows: u16,
    pub cursor: TermCursor,
    pub runs: Vec<ParsedRun>,
}

#[derive(Clone, Debug)]
pub struct TerminalGrid {
    pub process_id: String,
    pub epoch: u32,
    pub last_frame_seq: Option<u32>,
    pub last_resize_seq: u32,
    pub cols: u16,
    pub rows: u16,
    pub cells: Vec<TermCell>,
    pub cursor: TermCursor,
    pub generation: u64,
    pub frames_applied: u64,
    /// Selection and search state; its revision invalidates the compositor independently
    /// of frame damage.
    pub ui: super::TerminalUiState,
}

impl TerminalGrid {
    pub fn empty(cols: u16, rows: u16) -> Self {
        let cols = cols.max(1);
        let rows = rows.max(1);
        Self {
            process_id: String::new(),
            epoch: 0,
            last_frame_seq: None,
            last_resize_seq: 0,
            cols,
            rows,
            cells: vec![TermCell::default(); usize::from(cols) * usize::from(rows)],
            cursor: TermCursor::default(),
            generation: 1,
            frames_applied: 0,
            ui: super::TerminalUiState::default(),
        }
    }

    pub fn cell(&self, col: u16, row: u16) -> Option<&TermCell> {
        if col < self.cols && row < self.rows {
            self.cells.get(usize::from(row) * usize::from(self.cols) + usize::from(col))
        } else {
            None
        }
    }

    pub fn clear_for_process(&mut self, process_id: &str) {
        self.process_id = process_id.to_owned();
        self.expect_snapshot();
        self.cells.fill(TermCell::default());
        self.ui = super::TerminalUiState::default();
        self.generation = self.generation.wrapping_add(1);
    }

    /// Keeps the screen as it is until a new subscription's first snapshot replaces it.
    pub fn expect_snapshot(&mut self) {
        self.epoch = 0;
        self.last_frame_seq = None;
        self.last_resize_seq = 0;
    }

    /// Parses a binary v2/v3 frame and applies it if not stale. Returns `true` if grid changed.
    pub fn apply_bytes(&mut self, payload: &[u8]) -> Result<bool, &'static str> {
        let frame = parse_frame(payload)?;
        Ok(self.apply_parsed(frame))
    }

    pub fn apply_parsed(&mut self, frame: ParsedFrame) -> bool {
        let same_process = self.process_id == frame.process_id;
        if !same_process && !self.process_id.is_empty() {
            return false;
        }
        if same_process && frame.resize_seq < self.last_resize_seq {
            return false;
        }
        if same_process
            && self.epoch == frame.epoch
            && let Some(prev) = self.last_frame_seq
            && frame.frame_seq <= prev
        {
            return false;
        }
        if !frame.is_snapshot
            && (!same_process
                || self.epoch != frame.epoch
                || self.cols != frame.cols
                || self.rows != frame.rows)
        {
            return false;
        }

        if frame.is_snapshot || self.cols != frame.cols || self.rows != frame.rows {
            let size_changed = self.cols != frame.cols || self.rows != frame.rows;
            self.cols = frame.cols;
            self.rows = frame.rows;
            self.cells =
                vec![TermCell::default(); usize::from(frame.cols) * usize::from(frame.rows)];
            if size_changed {
                self.ui.selection = None;
                self.ui.touch();
            }
        }

        self.process_id = frame.process_id;
        self.epoch = frame.epoch;
        self.last_frame_seq = Some(frame.frame_seq);
        self.last_resize_seq = self.last_resize_seq.max(frame.resize_seq);
        self.cursor = frame.cursor;

        for run in frame.runs {
            let row = usize::from(run.row);
            let start = usize::from(run.start_col);
            let stride = usize::from(self.cols);
            for (i, cell) in run.cells.into_iter().enumerate() {
                let col = start + i;
                if row < usize::from(self.rows) && col < stride {
                    self.cells[row * stride + col] = cell;
                }
            }
        }

        self.generation = self.generation.wrapping_add(1);
        self.frames_applied = self.frames_applied.wrapping_add(1);
        if self.ui.search.open && !self.ui.search.query().is_empty() {
            self.refresh_search();
        }
        true
    }

    /// Deterministic ANSI-colored demo terminal screen for headless `--snap` and offline preview.
    pub fn sample_demo() -> Self {
        let cols = 92u16;
        let rows = 26u16;
        let mut grid = Self::empty(cols, rows);
        grid.process_id = "proc_cargo_watch".to_owned();
        grid.epoch = 1;
        grid.last_frame_seq = Some(42);
        grid.cursor = TermCursor {
            col: 18,
            row: 21,
            visible: true,
            shape: TermCursorShape::Block,
        };

        let mut put = |row: u16, mut col: u16, fg: u32, bg: u32, flags: u16, text: &str| {
            let stride = usize::from(cols);
            for ch in text.chars() {
                if usize::from(col) >= stride || row >= rows {
                    break;
                }
                grid.cells[usize::from(row) * stride + usize::from(col)] = TermCell {
                    ch,
                    flags,
                    fg,
                    bg,
                    hyperlink: None,
                };
                col += 1;
            }
        };

        let cyan = 0x22d3ee;
        let green = 0x4ade80;
        let amber = 0xfacc15;
        let red = 0xf87171;
        let blue = 0x60a5fa;
        let lilac = 0xc084fc;
        let muted = 0x71717a;
        let badge_bg = 0x1e293b;

        put(1, 2, badge_bg, green, FLAG_BOLD, " PATTERM ");
        put(1, 11, DEFAULT_FG, 0x27272a, 0, " patterm/rune-ui-spike ");
        put(
            1,
            35,
            cyan,
            DEFAULT_BG,
            FLAG_BOLD,
            "~/Dev/patterm-desktop/.worktrees/rune-ui-spike",
        );

        put(3, 2, green, DEFAULT_BG, FLAG_BOLD, "$");
        put(
            3,
            4,
            DEFAULT_FG,
            DEFAULT_BG,
            0,
            "cargo test --manifest-path ui/Cargo.toml",
        );

        put(5, 4, green, DEFAULT_BG, FLAG_BOLD, "Compiling");
        put(5, 14, DEFAULT_FG, DEFAULT_BG, 0, "patterm-protocol v0.1.0");
        put(6, 4, green, DEFAULT_BG, FLAG_BOLD, "Compiling");
        put(
            6,
            14,
            DEFAULT_FG,
            DEFAULT_BG,
            0,
            "patterm-ui v0.1.0 (rune rev 116a53ac)",
        );
        put(7, 5, green, DEFAULT_BG, FLAG_BOLD, "Finished");
        put(
            7,
            14,
            DEFAULT_FG,
            DEFAULT_BG,
            0,
            "`test` profile [unoptimized + debuginfo] in 4.18s",
        );
        put(8, 6, blue, DEFAULT_BG, FLAG_BOLD, "Running");
        put(
            8,
            14,
            DEFAULT_FG,
            DEFAULT_BG,
            0,
            "unittests src/lib.rs (target/debug/deps/patterm_ui)",
        );

        put(
            10,
            2,
            DEFAULT_FG,
            DEFAULT_BG,
            0,
            "test terminal::protocol::tests::decodes_v3_snapshot_and_links ... ",
        );
        put(10, 68, green, DEFAULT_BG, FLAG_BOLD, "ok");
        put(
            11,
            2,
            DEFAULT_FG,
            DEFAULT_BG,
            0,
            "test terminal::protocol::tests::applies_damage_and_rejects_stale ... ",
        );
        put(11, 71, green, DEFAULT_BG, FLAG_BOLD, "ok");
        put(
            12,
            2,
            DEFAULT_FG,
            DEFAULT_BG,
            0,
            "test terminal::protocol::tests::decodes_indexed_rgb_and_dim_colors ... ",
        );
        put(12, 73, green, DEFAULT_BG, FLAG_BOLD, "ok");

        put(14, 2, DEFAULT_FG, DEFAULT_BG, 0, "test result: ");
        put(14, 15, green, DEFAULT_BG, FLAG_BOLD, "ok.");
        put(
            14,
            19,
            DEFAULT_FG,
            DEFAULT_BG,
            0,
            " 6 passed; 0 failed; 0 ignored; 0 measured; finished in 0.01s",
        );

        put(16, 2, amber, DEFAULT_BG, FLAG_BOLD, "WASM");
        put(16, 7, muted, DEFAULT_BG, 0, "|");
        put(16, 9, cyan, DEFAULT_BG, 0, "http://127.0.0.1:8787/api/events");
        put(
            16,
            42,
            muted,
            DEFAULT_BG,
            FLAG_DIM,
            "v3 binary stream (WebGPU + WebGL2)",
        );

        put(17, 2, lilac, DEFAULT_BG, FLAG_BOLD, "DIFF");
        put(17, 7, muted, DEFAULT_BG, 0, "|");
        put(17, 9, green, DEFAULT_BG, 0, "+184 ");
        put(17, 14, red, DEFAULT_BG, 0, "-12 ");
        put(
            17,
            18,
            DEFAULT_FG,
            DEFAULT_BG,
            FLAG_UNDERLINE,
            "crates/patterm-protocol/src/workbench.rs",
        );

        put(
            19,
            2,
            muted,
            DEFAULT_BG,
            FLAG_DIM,
            "[17:42:09] terminal compositor: 1024x1024 R8Unorm atlas @ 2.0x HiDPI, 0% idle GPU",
        );
        put(21, 2, green, DEFAULT_BG, FLAG_BOLD, "rune-ui-spike");
        put(21, 16, cyan, DEFAULT_BG, FLAG_BOLD, ">");
        put(21, 18, DEFAULT_FG, DEFAULT_BG, 0, "ls -la ui/target/web/");

        grid
    }
}

pub fn decode_color(kind: u8, value: u32, fallback: u32) -> u32 {
    match kind {
        2 => value & 0x00ff_ffff,
        1 => {
            let idx = (value & 0xff) as usize;
            if idx < 16 {
                ANSI_16[idx]
            } else if idx < 232 {
                let n = idx - 16;
                let r_i = n / 36;
                let g_i = (n % 36) / 6;
                let b_i = n % 6;
                const LEVELS: [u32; 6] = [0, 95, 135, 175, 215, 255];
                (LEVELS[r_i] << 16) | (LEVELS[g_i] << 8) | LEVELS[b_i]
            } else {
                let gray = 8 + ((idx - 232) as u32) * 10;
                (gray << 16) | (gray << 8) | gray
            }
        }
        0 => match value {
            0..=15 => ANSI_16[value as usize],
            // DimBlack..=DimWhite (NamedColor::DimBlack = 259..=266)
            259..=266 => dim_rgb(ANSI_16[(value - 259) as usize]),
            256 | 267 => DEFAULT_FG,
            257 => DEFAULT_BG,
            258 => DEFAULT_FG, // Cursor uses the foreground in the default theme.
            268 => MUTED_FG,
            _ => fallback,
        },
        _ => fallback,
    }
}

pub fn dim_rgb(rgb: u32) -> u32 {
    let r = (((rgb >> 16) & 0xff) * 2) / 3;
    let g = (((rgb >> 8) & 0xff) * 2) / 3;
    let b = ((rgb & 0xff) * 2) / 3;
    (r << 16) | (g << 8) | b
}

pub fn rgb_to_srgb_vec4(rgb: u32, alpha: f32) -> [f32; 4] {
    [
        ((rgb >> 16) & 0xff) as f32 / 255.0,
        ((rgb >> 8) & 0xff) as f32 / 255.0,
        (rgb & 0xff) as f32 / 255.0,
        alpha,
    ]
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn u8(&mut self) -> Result<u8, &'static str> {
        let b = *self.buf.get(self.pos).ok_or("truncated u8")?;
        self.pos += 1;
        Ok(b)
    }

    fn u16(&mut self) -> Result<u16, &'static str> {
        let slice: [u8; 2] =
            self.buf.get(self.pos..self.pos + 2).ok_or("truncated u16")?.try_into().unwrap();
        self.pos += 2;
        Ok(u16::from_le_bytes(slice))
    }

    fn u32(&mut self) -> Result<u32, &'static str> {
        let slice: [u8; 4] =
            self.buf.get(self.pos..self.pos + 4).ok_or("truncated u32")?.try_into().unwrap();
        self.pos += 4;
        Ok(u32::from_le_bytes(slice))
    }

    fn str_bytes(&mut self, len: usize) -> Result<String, &'static str> {
        let slice = self.buf.get(self.pos..self.pos + len).ok_or("truncated utf8 slice")?;
        self.pos += len;
        Ok(String::from_utf8_lossy(slice).into_owned())
    }
}

/// The process a frame is for, without reading the rest of it.
pub fn frame_process(payload: &[u8]) -> Option<&str> {
    // Version, kind, frame, epoch and resize numbers, then the name and its length.
    let (len, rest) = payload.get(15..)?.split_first_chunk::<2>()?;
    std::str::from_utf8(rest.get(..usize::from(u16::from_le_bytes(*len)))?).ok()
}

pub fn parse_frame(payload: &[u8]) -> Result<ParsedFrame, &'static str> {
    let mut r = Reader::new(payload);
    let version = r.u16()?;
    if version != 2 && version != 3 {
        return Err("unsupported terminal frame version");
    }
    let raw_kind = r.u8()?;
    if raw_kind != 0 && raw_kind != 1 {
        return Err("invalid frame kind");
    }
    let is_snapshot = raw_kind == 0;
    let frame_seq = r.u32()?;
    let epoch = r.u32()?;
    let resize_seq = r.u32()?;
    let pid_len = usize::from(r.u16()?);
    let process_id = r.str_bytes(pid_len)?;
    let cols = r.u16()?;
    let rows = r.u16()?;
    if cols == 0 || rows == 0 {
        return Err("zero terminal dimensions");
    }
    let cursor_col = r.u16()?;
    let cursor_row = r.u16()?;
    let raw_visible = r.u8()?;
    let raw_shape = r.u8()?;
    if raw_visible > 1 || raw_shape > 3 {
        return Err("invalid cursor state");
    }
    let run_count = usize::from(r.u16()?);

    let mut runs = Vec::with_capacity(run_count.min(4096));
    for _ in 0..run_count {
        let row = r.u16()?;
        let start_col = r.u16()?;
        let cell_count = r.u16()?;
        if row >= rows || start_col >= cols || start_col.saturating_add(cell_count) > cols {
            return Err("run out of bounds");
        }
        let mut cells = Vec::with_capacity(usize::from(cell_count));
        for _ in 0..cell_count {
            let cp = r.u32()?;
            let flags = r.u16()?;
            let fg_kind = r.u8()?;
            let fg_val = r.u32()?;
            let bg_kind = r.u8()?;
            let bg_val = r.u32()?;
            let ch = if cp == 0 {
                ' '
            } else {
                char::from_u32(cp).unwrap_or('\u{FFFD}')
            };
            cells.push(TermCell {
                ch,
                flags,
                fg: decode_color(fg_kind, fg_val, DEFAULT_FG),
                bg: decode_color(bg_kind, bg_val, DEFAULT_BG),
                hyperlink: None,
            });
        }
        runs.push(ParsedRun {
            row,
            start_col,
            cells,
        });
    }

    if version >= 3 {
        let link_count = usize::from(r.u16()?);
        for _ in 0..link_count {
            let run_idx = usize::from(r.u16()?);
            let start = usize::from(r.u16()?);
            let count = usize::from(r.u16()?);
            let uri_len = usize::from(r.u16()?);
            let uri = r.str_bytes(uri_len)?;
            let run = runs.get_mut(run_idx).ok_or("link run out of bounds")?;
            if count == 0 || start + count > run.cells.len() {
                return Err("link range out of bounds");
            }
            for cell in &mut run.cells[start..start + count] {
                cell.hyperlink = Some(uri.clone());
            }
        }
    }

    if r.pos != payload.len() {
        return Err("trailing bytes in frame");
    }

    let mut shape = match raw_shape {
        1 => TermCursorShape::Beam,
        2 => TermCursorShape::Underline,
        3 => TermCursorShape::Hidden,
        _ => TermCursorShape::Block,
    };
    let mut visible = raw_visible == 1;
    if shape == TermCursorShape::Hidden {
        visible = false;
    }
    if !visible {
        shape = TermCursorShape::Hidden;
    }

    Ok(ParsedFrame {
        process_id,
        is_snapshot,
        frame_seq,
        epoch,
        resize_seq,
        cols,
        rows,
        cursor: TermCursor {
            col: cursor_col.min(cols - 1),
            row: cursor_row.min(rows - 1),
            visible,
            shape,
        },
        runs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_test_frame(
        version: u16,
        kind: u8,
        seq: u32,
        epoch: u32,
        resize_seq: u32,
        pid: &str,
        cols: u16,
        rows: u16,
        runs: &[(u16, u16, Vec<(char, u16, u8, u32, u8, u32)>)],
        links: &[(u16, u16, u16, &str)],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&version.to_le_bytes());
        out.push(kind);
        out.extend_from_slice(&seq.to_le_bytes());
        out.extend_from_slice(&epoch.to_le_bytes());
        out.extend_from_slice(&resize_seq.to_le_bytes());
        out.extend_from_slice(&(pid.len() as u16).to_le_bytes());
        out.extend_from_slice(pid.as_bytes());
        out.extend_from_slice(&cols.to_le_bytes());
        out.extend_from_slice(&rows.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes()); // cursor_col
        out.extend_from_slice(&0u16.to_le_bytes()); // cursor_row
        out.push(1); // visible
        out.push(0); // block
        out.extend_from_slice(&(runs.len() as u16).to_le_bytes());
        for (row, start, cells) in runs {
            out.extend_from_slice(&row.to_le_bytes());
            out.extend_from_slice(&start.to_le_bytes());
            out.extend_from_slice(&(cells.len() as u16).to_le_bytes());
            for (ch, flags, fk, fv, bk, bv) in cells {
                out.extend_from_slice(&(*ch as u32).to_le_bytes());
                out.extend_from_slice(&flags.to_le_bytes());
                out.push(*fk);
                out.extend_from_slice(&fv.to_le_bytes());
                out.push(*bk);
                out.extend_from_slice(&bv.to_le_bytes());
            }
        }
        if version >= 3 {
            out.extend_from_slice(&(links.len() as u16).to_le_bytes());
            for (run_idx, start, count, uri) in links {
                out.extend_from_slice(&run_idx.to_le_bytes());
                out.extend_from_slice(&start.to_le_bytes());
                out.extend_from_slice(&count.to_le_bytes());
                out.extend_from_slice(&(uri.len() as u16).to_le_bytes());
                out.extend_from_slice(uri.as_bytes());
            }
        }
        out
    }

    #[test]
    fn decodes_v3_snapshot_and_links() {
        let mut grid = TerminalGrid::empty(4, 2);
        let row0 = vec![
            ('O', FLAG_BOLD, 0, 2, 0, 257),
            ('K', FLAG_UNDERLINE, 2, 0x112233, 0, 257),
            (' ', 0, 0, 256, 0, 257),
            ('!', 0, 1, 196, 0, 257),
        ];
        let row1 = vec![(' ', 0, 0, 256, 0, 257); 4];
        let bytes = encode_test_frame(
            3,
            0,
            1,
            7,
            1,
            "pty_1",
            4,
            2,
            &[(0, 0, row0), (1, 0, row1)],
            &[(0, 0, 2, "https://patterm.dev")],
        );
        assert!(grid.apply_bytes(&bytes).unwrap());
        assert_eq!(grid.process_id, "pty_1");
        assert_eq!(grid.cell(0, 0).unwrap().ch, 'O');
        assert_eq!(grid.cell(0, 0).unwrap().fg, ANSI_16[2]);
        assert_eq!(
            grid.cell(1, 0).unwrap().hyperlink.as_deref(),
            Some("https://patterm.dev")
        );
        assert_eq!(grid.cell(1, 0).unwrap().fg, 0x112233);
        assert_eq!(grid.cell(3, 0).unwrap().fg, 0xff0000);
    }

    #[test]
    fn applies_damage_and_rejects_stale_or_wrong_epoch() {
        let mut grid = TerminalGrid::empty(4, 2);
        let blank = vec![('a', 0, 0, 256, 0, 257); 4];
        let snap = encode_test_frame(
            3,
            0,
            10,
            1,
            2,
            "pty_1",
            4,
            2,
            &[(0, 0, blank.clone()), (1, 0, blank)],
            &[],
        );
        assert!(grid.apply_bytes(&snap).unwrap());

        let stale = encode_test_frame(
            3,
            1,
            9,
            1,
            2,
            "pty_1",
            4,
            2,
            &[(0, 0, vec![('X', 0, 0, 256, 0, 257)])],
            &[],
        );
        assert!(!grid.apply_bytes(&stale).unwrap());
        assert_eq!(grid.cell(0, 0).unwrap().ch, 'a');

        let damage = encode_test_frame(
            3,
            1,
            11,
            1,
            2,
            "pty_1",
            4,
            2,
            &[(0, 2, vec![('Z', FLAG_INVERSE, 0, 1, 0, 2)])],
            &[],
        );
        assert!(grid.apply_bytes(&damage).unwrap());
        assert_eq!(grid.cell(2, 0).unwrap().ch, 'Z');

        let wrong_epoch_damage = encode_test_frame(
            3,
            1,
            12,
            2,
            2,
            "pty_1",
            4,
            2,
            &[(0, 0, vec![('Q', 0, 0, 256, 0, 257)])],
            &[],
        );
        assert!(!grid.apply_bytes(&wrong_epoch_damage).unwrap());
    }

    #[test]
    fn adversarial_late_snapshot_cannot_replace_the_selected_terminal() {
        let mut grid = TerminalGrid::empty(4, 2);
        grid.clear_for_process("pty_2");
        let old = encode_test_frame(3, 0, 10, 1, 2, "pty_1", 4, 2, &[], &[]);
        assert!(!grid.apply_bytes(&old).unwrap());
        assert_eq!(grid.process_id, "pty_2");
    }

    #[test]
    fn a_new_subscription_keeps_the_screen_until_its_snapshot() {
        let cell = |ch| [(0, 0, vec![(ch, 0, 0, 256, 0, 257)])];
        let mut grid = TerminalGrid::empty(4, 2);
        let before = encode_test_frame(3, 0, 50, 7, 9, "pty", 4, 2, &cell('A'), &[]);
        assert!(grid.apply_bytes(&before).unwrap());
        grid.expect_snapshot();
        assert_eq!(grid.cells[0].ch, 'A');
        let damage = encode_test_frame(3, 1, 51, 7, 9, "pty", 4, 2, &cell('B'), &[]);
        assert!(!grid.apply_bytes(&damage).unwrap(), "damage needs a snapshot first");
        let snapshot = encode_test_frame(3, 0, 1, 2, 1, "pty", 4, 2, &cell('C'), &[]);
        assert!(grid.apply_bytes(&snapshot).unwrap());
        assert_eq!(grid.cells[0].ch, 'C');
    }

    #[test]
    fn rejects_truncated_frame() {
        let mut grid = TerminalGrid::empty(4, 2);
        assert!(grid.apply_bytes(&[3, 0, 0]).is_err());
    }

    #[test]
    fn decodes_indexed_and_grayscale_colors() {
        assert_eq!(decode_color(1, 232, DEFAULT_FG), 0x080808);
        assert_eq!(decode_color(1, 255, DEFAULT_FG), 0xeeeeee);
        assert_eq!(decode_color(1, 21, DEFAULT_FG), 0x0000ff);
        assert_eq!(decode_color(0, 257, DEFAULT_FG), DEFAULT_BG);
    }
}
