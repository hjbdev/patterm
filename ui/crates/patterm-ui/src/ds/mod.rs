//! Patterm Design System (`src/ds/`): 1:1 Rust translation of the verified 5-page
//! Penpot `"Patterm Design System"` (`eefcddd4-c46e-813b-8009-111420291de1`).
//!
//! Structure:
//! - [`tokens`] — 76 Dark Zinc colours, `@pierre/diffs` colours, exact `--radius: 0.8rem`
//!   radii, sizing constants, semantic typography roles (`ty`), and unified elevation shadows.
//! - [`faces`] — 15-colour OKLCH `faceWash` / `facePalette` for `StatusLabelPill`.
//! - [`icons`] — Lucide SVG icon catalog + Patterm agent harness icons.
//! - [`kit`] — `patterm_kit()` (`rune_kit::Kit` configured with exact Dark Zinc metrics &
//!   unified 1px `#27272A` overlay borders).

pub mod faces;
pub mod icons;
pub mod kit;
pub mod tokens;

pub use faces::{StatusLabelPalette, face_hue, face_svg, status_label_palette};
pub use kit::{patterm_kit, patterm_markdown_style};
pub use tokens::{Colors, DiffColors, c, diff_c, r, shadows, sz, ty};
