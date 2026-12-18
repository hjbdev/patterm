//! The interface and terminal typefaces the owner picks in Settings.
//!
//! Bundled families come from the font files Patterm ships. The native app also draws fonts
//! installed on this computer, found by family name only: a saved name never reaches the file
//! system. A name nothing here answers to falls back to a bundled family, and [`Pick::missing`]
//! says so, so Settings never claims a font it isn't drawing.

use std::cell::RefCell;
use std::rc::Rc;

use fontdue::{Font, FontSettings};
use patterm_protocol::settings::{TerminalFont, TerminalFontPreset, UiFont, UiFontPreset};

/// Families read from one custom list; the rest are ignored.
const MAX_FAMILIES: usize = 8;
/// The largest installed font file terminals load.
#[cfg(not(target_arch = "wasm32"))]
const MAX_FONT_BYTES: usize = 32 * 1024 * 1024;

macro_rules! bundled {
    ($dir:literal: $($file:literal),+ $(,)?) => {
        &[$(include_bytes!(concat!(
            "../../../../resources/js/assets/fonts/", $dir, "/", $dir, "-", $file, ".woff2"
        ))),+]
    };
}

type Files = &'static [&'static [u8]];

// Interface families carry their Latin faces. Text outside them draws in Inter, which is whole.
const GEIST: Files = bundled!("geist": "latin-400-normal", "latin-400-italic", "latin-500-normal",
    "latin-500-italic", "latin-600-normal", "latin-600-italic", "latin-700-normal", "latin-700-italic");
const FIRA_SANS: Files = bundled!("fira-sans": "latin-400-normal", "latin-400-italic", "latin-500-normal",
    "latin-500-italic", "latin-600-normal", "latin-600-italic", "latin-700-normal", "latin-700-italic");
const PLEX_SANS: Files = bundled!("ibm-plex-sans": "latin-400-normal", "latin-400-italic", "latin-500-normal",
    "latin-500-italic", "latin-600-normal", "latin-600-italic", "latin-700-normal", "latin-700-italic");

// Terminal families carry every subset, Latin first, because it holds the cell metrics.
const JETBRAINS: Files = bundled!("jetbrains-mono": "latin-400-normal", "latin-ext-400-normal",
    "greek-400-normal", "cyrillic-400-normal", "cyrillic-ext-400-normal", "vietnamese-400-normal");
const GEIST_MONO: Files = bundled!("geist-mono": "latin-400-normal", "latin-ext-400-normal",
    "symbols2-400-normal", "cyrillic-400-normal", "cyrillic-ext-400-normal", "vietnamese-400-normal");
const FIRA_CODE: Files = bundled!("fira-code": "latin-400-normal", "latin-ext-400-normal",
    "symbols2-400-normal", "greek-400-normal", "greek-ext-400-normal", "cyrillic-400-normal",
    "cyrillic-ext-400-normal");
const IOSEVKA: Files = bundled!("iosevka": "latin-400-normal");
const SOURCE_CODE: Files = bundled!("source-code-pro": "latin-400-normal", "latin-ext-400-normal",
    "greek-400-normal", "greek-ext-400-normal", "cyrillic-400-normal", "cyrillic-ext-400-normal",
    "vietnamese-400-normal");
const COMIC_MONO: Files = bundled!("comic-mono": "latin-400-normal");

/// A typeface as chosen and as drawn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pick {
    /// The family drawn.
    pub family: String,
    /// The choice that isn't available here, when `family` stands in for it.
    pub missing: Option<String>,
}

impl Pick {
    fn drawn(family: &str) -> Self {
        Self {
            family: family.to_owned(),
            missing: None,
        }
    }

    fn instead(family: &str, missing: impl Into<String>) -> Self {
        Self {
            family: family.to_owned(),
            missing: Some(missing.into()),
        }
    }
}

/// The family names in a CSS list, in order and unquoted.
fn family_names(list: &str) -> Vec<&str> {
    list.split(',')
        .map(|name| name.trim().trim_matches(['"', '\'']).trim())
        .filter(|name| !name.is_empty() && !name.chars().any(char::is_control))
        .take(MAX_FAMILIES)
        .collect()
}

/// A bundled interface family by name. Inter is always registered, so it has no files.
fn bundled_ui(name: &str) -> Option<(&'static str, Files)> {
    [
        ("Inter", &[] as Files),
        ("Geist", GEIST),
        ("Fira Sans", FIRA_SANS),
        ("IBM Plex Sans", PLEX_SANS),
    ]
    .into_iter()
    .find(|(family, _)| family.eq_ignore_ascii_case(name))
}

/// A bundled terminal family by name. IBM Plex Mono is Rune's own, so it has no files here.
fn bundled_terminal(name: &str) -> Option<(&'static str, Files)> {
    [
        ("JetBrains Mono", JETBRAINS),
        ("Geist Mono", GEIST_MONO),
        ("Fira Code", FIRA_CODE),
        ("Iosevka", IOSEVKA),
        ("IBM Plex Mono", &[] as Files),
        ("Source Code Pro", SOURCE_CODE),
        ("Comic Mono", COMIC_MONO),
    ]
    .into_iter()
    .find(|(family, _)| family.eq_ignore_ascii_case(name))
}

/// The interface family to draw, and the bundled files it needs registered.
pub fn interface(font: &UiFont) -> (Pick, Files) {
    let bundled = |name: &str| {
        let (family, files) = bundled_ui(name).expect("a bundled interface family");
        (Pick::drawn(family), files)
    };
    let inter = |missing: &str| (Pick::instead("Inter", missing), &[] as Files);
    match font.preset {
        UiFontPreset::Inter => bundled("Inter"),
        UiFontPreset::Geist => bundled("Geist"),
        UiFontPreset::FiraSans => bundled("Fira Sans"),
        UiFontPreset::IbmPlexSans => bundled("IBM Plex Sans"),
        UiFontPreset::System => match installed::system_ui() {
            Some(family) => (Pick::drawn(&family), &[]),
            None => inter("The system font"),
        },
        UiFontPreset::Custom => {
            let names = family_names(font.custom_family.as_str());
            for name in &names {
                if let Some((family, files)) = bundled_ui(name) {
                    return (Pick::drawn(family), files);
                }
                let found = if is_generic(name) {
                    installed::system_ui()
                } else {
                    installed::family(name)
                };
                if let Some(family) = found {
                    return (Pick::drawn(&family), &[]);
                }
            }
            match names.first() {
                Some(name) => inter(name),
                None => bundled("Inter"),
            }
        }
    }
}

/// A bundled interface file ready to register under `family`. Some weights name themselves as a
/// family of their own ("Fira Sans Medium"), where text asking for that weight would miss them.
pub fn interface_face(family: &str, file: &[u8]) -> Option<Vec<u8>> {
    let mut sfnt = rune::text::decode_woff2(file).ok()?;
    name_family(&mut sfnt, family)?;
    Some(sfnt)
}

/// Shortens the family names in `sfnt` that start with `family` to just that.
fn name_family(sfnt: &mut [u8], family: &str) -> Option<()> {
    const FAMILY: usize = 1;
    const TYPOGRAPHIC_FAMILY: usize = 16;
    let u16_at = |data: &[u8], at: usize| {
        Some(usize::from(u16::from_be_bytes(
            data.get(at..at + 2)?.try_into().ok()?,
        )))
    };
    let table = (0..u16_at(sfnt, 4)?)
        .filter_map(|i| sfnt.get(12 + i * 16..28 + i * 16))
        .find(|entry| entry.starts_with(b"name"))?;
    let name = u32::from_be_bytes(table[8..12].try_into().ok()?) as usize;
    let strings = name + u16_at(sfnt, name + 4)?;
    let utf16: Vec<u8> = family.encode_utf16().flat_map(u16::to_be_bytes).collect();
    for i in 0..u16_at(sfnt, name + 2)? {
        let record = name + 6 + i * 12;
        if !matches!(u16_at(sfnt, record + 6)?, FAMILY | TYPOGRAPHIC_FAMILY) {
            continue;
        }
        let (len, offset) = (u16_at(sfnt, record + 8)?, u16_at(sfnt, record + 10)?);
        let text = sfnt.get(strings + offset..strings + offset + len)?;
        // Macintosh names are one byte a character; the others are UTF-16.
        let wanted = if u16_at(sfnt, record)? == 1 {
            family.as_bytes()
        } else {
            &utf16
        };
        if text.starts_with(wanted) {
            let short = u16::try_from(wanted.len()).ok()?.to_be_bytes();
            sfnt[record + 8..record + 10].copy_from_slice(&short);
        }
    }
    Some(())
}

/// The CSS keywords for whatever this computer uses.
fn is_generic(name: &str) -> bool {
    [
        "system-ui",
        "ui-sans-serif",
        "sans-serif",
        "ui-monospace",
        "monospace",
    ]
    .iter()
    .any(|generic| generic.eq_ignore_ascii_case(name))
}

/// The faces terminals draw with: the chosen family, then IBM Plex Mono for what it lacks.
pub struct TerminalFaces {
    faces: Vec<Font>,
    /// Changes with the faces, so glyph caches know to start again.
    pub epoch: u64,
}

impl TerminalFaces {
    fn new(mut faces: Vec<Font>, epoch: u64) -> Self {
        faces.push(
            Font::from_bytes(rune_theme_opencode::FONTS[1], FontSettings::default())
                .expect("bundled IBM Plex Mono font"),
        );
        Self { faces, epoch }
    }

    /// The face that sets the cell's size and baseline.
    pub fn primary(&self) -> &Font {
        &self.faces[0]
    }

    /// `ch` drawn at `px`, from the first face that has it. A face with wider cells than the
    /// chosen one is drawn smaller so its glyphs stay inside the cell.
    pub fn rasterize(&self, ch: char, px: f32) -> (fontdue::Metrics, Vec<u8>) {
        let face = self.faces.iter().find(|face| face.has_glyph(ch)).unwrap_or(self.primary());
        let cell = |font: &Font| font.metrics('M', px).advance_width;
        let (ours, theirs) = (cell(self.primary()), cell(face));
        let px = if ours > 1.0 && theirs > ours {
            px * ours / theirs
        } else {
            px
        };
        face.rasterize(ch, px)
    }
}

thread_local! {
    /// Windows, their state and the compositor share the main thread.
    static TERMINAL: RefCell<Rc<TerminalFaces>> = RefCell::new(Rc::new(TerminalFaces::new(Vec::new(), 0)));
}

/// The faces terminals draw with now.
pub fn terminal_faces() -> Rc<TerminalFaces> {
    TERMINAL.with_borrow(Rc::clone)
}

/// `family` as one entry of a CSS list.
pub fn quoted(family: &str) -> String {
    format!("\"{}\"", family.replace(['"', '\\'], ""))
}

/// `family` for a text style, which holds a name for good. Each name is kept once.
pub fn named(family: &str) -> rune::Family {
    thread_local! {
        static NAMES: RefCell<std::collections::HashSet<&'static str>> = RefCell::default();
    }
    NAMES.with_borrow_mut(|names| {
        rune::Family::Named(names.get(family).copied().unwrap_or_else(|| {
            let name: &'static str = Box::leak(family.to_owned().into_boxed_str());
            names.insert(name);
            name
        }))
    })
}

/// Draws terminals in `font` from now on. Returns the family, with its Latin file when bundled
/// so ordinary text can sample it.
pub fn use_terminal(font: &TerminalFont) -> (Pick, Option<&'static [u8]>) {
    let (pick, faces) = terminal(font);
    let file = bundled_terminal(&pick.family).and_then(|(_, files)| files.first().copied());
    TERMINAL.with_borrow_mut(|current| {
        *current = Rc::new(TerminalFaces::new(faces, current.epoch + 1));
    });
    (pick, file)
}

fn terminal(font: &TerminalFont) -> (Pick, Vec<Font>) {
    let bundled = |name: &str| {
        let (family, files) = bundled_terminal(name).expect("a bundled terminal family");
        (Pick::drawn(family), decode(files))
    };
    let jetbrains = |missing: &str| (Pick::instead("JetBrains Mono", missing), decode(JETBRAINS));
    let custom;
    let names: Vec<&str> = match font.preset {
        TerminalFontPreset::JetbrainsMono => return bundled("JetBrains Mono"),
        TerminalFontPreset::GeistMono => return bundled("Geist Mono"),
        TerminalFontPreset::FiraCode => return bundled("Fira Code"),
        TerminalFontPreset::Iosevka => return bundled("Iosevka"),
        TerminalFontPreset::IbmPlexMono => return bundled("IBM Plex Mono"),
        TerminalFontPreset::SourceCodePro => return bundled("Source Code Pro"),
        TerminalFontPreset::ComicMono => return bundled("Comic Mono"),
        TerminalFontPreset::JetbrainsNerd => {
            vec!["JetBrainsMono Nerd Font", "JetBrainsMono Nerd Font Mono"]
        }
        TerminalFontPreset::SystemMono => vec!["monospace"],
        TerminalFontPreset::Custom => {
            custom = font.custom_family.as_str().to_owned();
            family_names(&custom)
        }
    };
    for name in &names {
        if let Some((family, files)) = bundled_terminal(name) {
            return (Pick::drawn(family), decode(files));
        }
        if let Some((family, face)) = installed::terminal_face(name) {
            return (Pick::drawn(&family), vec![face]);
        }
    }
    match (font.preset, names.first()) {
        (TerminalFontPreset::SystemMono, _) => jetbrains("The system monospace font"),
        (_, Some(name)) => jetbrains(name),
        (_, None) => bundled("JetBrains Mono"),
    }
}

fn decode(files: Files) -> Vec<Font> {
    files
        .iter()
        .filter_map(|file| {
            let sfnt = rune::text::decode_woff2(file).ok()?;
            Font::from_bytes(sfnt, FontSettings::default()).ok()
        })
        .collect()
}

/// Fonts installed on this computer, by family name.
#[cfg(not(target_arch = "wasm32"))]
mod installed {
    use fontdue::{Font, FontSettings};
    use fontique::{Collection, FamilyInfo, FontStyle, FontWeight, FontWidth, GenericFamily};

    use super::{MAX_FONT_BYTES, is_generic};

    thread_local! {
        static FONTS: std::cell::RefCell<Collection> = std::cell::RefCell::new(Collection::new(Default::default()));
    }

    fn find(name: &str) -> Option<FamilyInfo> {
        FONTS.with_borrow_mut(|fonts| fonts.family_by_name(name))
    }

    fn generic(kinds: &[GenericFamily]) -> Option<FamilyInfo> {
        FONTS.with_borrow_mut(|fonts| {
            kinds.iter().find_map(|kind| {
                let id = fonts.generic_families(*kind).next()?;
                fonts.family(id)
            })
        })
    }

    pub fn family(name: &str) -> Option<String> {
        find(name).map(|family| family.name().to_owned())
    }

    pub fn system_ui() -> Option<String> {
        generic(&[
            GenericFamily::SystemUi,
            GenericFamily::UiSansSerif,
            GenericFamily::SansSerif,
        ])
        .map(|family| family.name().to_owned())
    }

    /// The regular face of an installed monospace family.
    pub fn terminal_face(name: &str) -> Option<(String, Font)> {
        let family = if is_generic(name) {
            generic(&[GenericFamily::UiMonospace, GenericFamily::Monospace])?
        } else {
            find(name)?
        };
        let info =
            family.match_font(FontWidth::NORMAL, FontStyle::Normal, FontWeight::NORMAL, false)?;
        let data = info.load(None).filter(|data| data.as_ref().len() <= MAX_FONT_BYTES)?;
        let settings = FontSettings {
            collection_index: info.index(),
            ..Default::default()
        };
        let face = Font::from_bytes(data.as_ref(), settings).ok()?;
        face.has_glyph('M').then(|| (family.name().to_owned(), face))
    }
}

/// A web page can't read installed fonts, so only bundled families draw here.
#[cfg(target_arch = "wasm32")]
mod installed {
    pub fn family(_: &str) -> Option<String> {
        None
    }

    pub fn system_ui() -> Option<String> {
        None
    }

    pub fn terminal_face(_: &str) -> Option<(String, fontdue::Font)> {
        None
    }
}
