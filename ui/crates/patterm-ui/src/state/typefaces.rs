//! Puts the typefaces saved in Settings into effect.

use patterm_protocol::settings::{TerminalFont, UiFont};
use rune::Family;

use super::AppState;
use crate::fonts::{self, Pick};

/// The typefaces in effect, and what each was chosen from.
#[derive(Default)]
pub struct Typefaces {
    interface: Option<(UiFont, Pick)>,
    terminal: Option<(TerminalFont, Pick)>,
}

impl Typefaces {
    pub fn interface(&self) -> Option<&Pick> {
        self.interface.as_ref().map(|(_, pick)| pick)
    }

    pub fn terminal(&self) -> Option<&Pick> {
        self.terminal.as_ref().map(|(_, pick)| pick)
    }

    /// The terminal's family for text outside a terminal, such as the preview in Settings.
    pub fn terminal_family(&self) -> Family {
        self.terminal().map_or(Family::Mono, |pick| fonts::named(&pick.family))
    }
}

impl AppState {
    /// Draws in the saved typefaces once they change. Resolving one reads the installed fonts,
    /// so it happens here rather than in a view.
    pub(super) fn typefaces_poll(&mut self, tx: &mut rune::Tx) -> bool {
        let saved = &self.settings.appearance;
        let mut changed = false;
        if self.typefaces.interface.as_ref().is_none_or(|(font, _)| *font != saved.ui_font) {
            let (pick, files) = fonts::interface(&saved.ui_font);
            for file in files {
                if let Some(face) = fonts::interface_face(&pick.family, file) {
                    tx.add_font(face);
                }
            }
            let (inter, mono) = rune_theme_opencode::FAMILIES;
            let sans = if pick.family == inter {
                inter.to_owned()
            } else {
                format!("{}, {inter}", fonts::quoted(&pick.family))
            };
            tx.set_font_families(sans, mono);
            self.typefaces.interface = Some((saved.ui_font.clone(), pick));
            changed = true;
        }
        if self
            .typefaces
            .terminal
            .as_ref()
            .is_none_or(|(font, _)| *font != saved.terminal_font)
        {
            let (pick, preview) = fonts::use_terminal(&saved.terminal_font);
            if let Some(file) = preview {
                tx.add_static_font(file);
            }
            self.typefaces.terminal = Some((saved.terminal_font.clone(), pick));
            self.refit_terminals();
            changed = true;
        }
        changed
    }
}
