//! Keysym names and the server keymap (spec §9.3).
//!
//! Key names are hand-written X keysym names (no crate is needed: the set is small and fixed).
//! Keycodes are never tabulated: [`Keymap`] is read from the server (GetKeyboardMapping) and
//! reversed on demand.
use super::conn::X;
use crate::cli::error::{CliError, ErrorCode};
use serde_json::json;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::ConnectionExt as _;

pub type Keysym = u32;

pub const SHIFT_L: Keysym = 0xffe1;
pub const SHIFT_R: Keysym = 0xffe2;

/// Punctuation keysym names by ASCII character (alphanumerics are named by themselves).
const PUNCT: &[(&str, char)] = &[
    ("space", ' '),
    ("exclam", '!'),
    ("quotedbl", '"'),
    ("numbersign", '#'),
    ("dollar", '$'),
    ("percent", '%'),
    ("ampersand", '&'),
    ("apostrophe", '\''),
    ("parenleft", '('),
    ("parenright", ')'),
    ("asterisk", '*'),
    ("plus", '+'),
    ("comma", ','),
    ("minus", '-'),
    ("period", '.'),
    ("slash", '/'),
    ("colon", ':'),
    ("semicolon", ';'),
    ("less", '<'),
    ("equal", '='),
    ("greater", '>'),
    ("question", '?'),
    ("at", '@'),
    ("bracketleft", '['),
    ("backslash", '\\'),
    ("bracketright", ']'),
    ("asciicircum", '^'),
    ("underscore", '_'),
    ("grave", '`'),
    ("braceleft", '{'),
    ("bar", '|'),
    ("braceright", '}'),
    ("asciitilde", '~'),
];

/// Non-ASCII-range keysyms by name (the first entry for a value is its canonical name).
const NAMED: &[(&str, Keysym)] = &[
    ("Return", 0xff0d),
    ("Escape", 0xff1b),
    ("BackSpace", 0xff08),
    ("Tab", 0xff09),
    ("ISO_Left_Tab", 0xfe20),
    ("Delete", 0xffff),
    ("Insert", 0xff63),
    ("Home", 0xff50),
    ("End", 0xff57),
    ("Prior", 0xff55),
    ("Page_Up", 0xff55),
    ("Next", 0xff56),
    ("Page_Down", 0xff56),
    ("Left", 0xff51),
    ("Up", 0xff52),
    ("Right", 0xff53),
    ("Down", 0xff54),
    ("Shift_L", SHIFT_L),
    ("Shift_R", SHIFT_R),
    ("Control_L", 0xffe3),
    ("Control_R", 0xffe4),
    ("Caps_Lock", 0xffe5),
    ("Meta_L", 0xffe7),
    ("Meta_R", 0xffe8),
    ("Alt_L", 0xffe9),
    ("Alt_R", 0xffea),
    ("Super_L", 0xffeb),
    ("Super_R", 0xffec),
    ("Num_Lock", 0xff7f),
    ("Menu", 0xff67),
    ("Print", 0xff61),
    ("Pause", 0xff13),
    ("Scroll_Lock", 0xff14),
    ("KP_Enter", 0xff8d),
    ("KP_Multiply", 0xffaa),
    ("KP_Add", 0xffab),
    ("KP_Subtract", 0xffad),
    ("KP_Decimal", 0xffae),
    ("KP_Divide", 0xffaf),
];

fn unknown_key(name: &str) -> CliError {
    CliError::new(ErrorCode::UnknownKey, format!("unknown key name '{name}'"))
        .hint("use X keysym names such as Return, Escape, Tab, Left, F5, a; modifiers are ctrl, shift, alt, super")
        .details(json!({"name": name}))
}

/// Keysym of an X keysym name (case-sensitive) or the aliases `enter` / `esc` (case-insensitive).
pub fn keysym_from_name(name: &str) -> Option<Keysym> {
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "enter" => return keysym_from_name("Return"),
        "esc" => return keysym_from_name("Escape"),
        _ => {}
    }
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.clone().next())
        && c.is_ascii_alphanumeric()
    {
        return Some(c as Keysym);
    }
    if let Some((_, c)) = PUNCT.iter().find(|(n, _)| *n == name) {
        return Some(*c as Keysym);
    }
    if let Some((_, k)) = NAMED.iter().find(|(n, _)| *n == name) {
        return Some(*k);
    }
    if let Some(n) = name.strip_prefix('F')
        && !n.starts_with('0')
        && let Ok(n) = n.parse::<u32>()
        && (1..=24).contains(&n)
    {
        return Some(0xffbe + n - 1);
    }
    if let Some(d) = name.strip_prefix("KP_")
        && d.len() == 1
        && let Some(n) = d.chars().next().and_then(|c| c.to_digit(10))
    {
        return Some(0xffb0 + n);
    }
    None
}

/// Canonical name of a keysym for messages.
pub fn keysym_name(k: Keysym) -> String {
    if let Some(c) = char::from_u32(k).filter(|c| (' '..='~').contains(c)) {
        if c.is_ascii_alphanumeric() {
            return c.to_string();
        }
        if let Some((n, _)) = PUNCT.iter().find(|(_, p)| *p == c) {
            return (*n).to_string();
        }
    }
    if let Some((n, _)) = NAMED.iter().find(|(_, v)| *v == k) {
        return (*n).to_string();
    }
    if (0xffbe..=0xffd5).contains(&k) {
        return format!("F{}", k - 0xffbe + 1);
    }
    if (0xffb0..=0xffb9).contains(&k) {
        return format!("KP_{}", k - 0xffb0);
    }
    format!("0x{k:x}")
}

fn modifier(name: &str) -> Option<Keysym> {
    match name.to_ascii_lowercase().as_str() {
        "ctrl" => Some(0xffe3),
        "shift" => Some(SHIFT_L),
        "alt" => Some(0xffe9),
        "super" => Some(0xffeb),
        _ => None,
    }
}

/// Parse `mod+...+key` into (modifier keysyms in order, key keysym).
pub fn parse_combo(combo: &str) -> Result<(Vec<Keysym>, Keysym), CliError> {
    let parts: Vec<&str> = combo.split('+').collect();
    let (key, mods) = parts.split_last().expect("split yields at least one part");
    let mut out = Vec::with_capacity(mods.len());
    for m in mods {
        out.push(modifier(m).ok_or_else(|| {
            let mut e = unknown_key(m);
            e.message = if m.is_empty() {
                format!("empty key name in '{combo}'")
            } else {
                format!("unknown modifier '{m}'")
            };
            e
        })?);
    }
    let key = keysym_from_name(key).ok_or_else(|| {
        let mut e = unknown_key(key);
        if key.is_empty() {
            e.message = format!("empty key name in '{combo}'");
        }
        e
    })?;
    Ok((out, key))
}

/// `type` accepts printable ASCII only. The error names the first offending character.
pub fn validate_text(text: &str) -> Result<(), CliError> {
    match text
        .chars()
        .enumerate()
        .find(|(_, c)| !(' '..='~').contains(c))
    {
        None => Ok(()),
        Some((index, c)) => Err(CliError::new(
            ErrorCode::UnsupportedCharacter,
            format!("unsupported character U+{:04X} at index {index}", c as u32),
        )
        .hint(
            "use 'scryport key Return' / 'scryport key Tab' for newline and tab; only printable ASCII is supported",
        )
        .details(json!({"index": index, "codepoint": c as u32}))),
    }
}

/// The server's keycode → keysym table, reversed on demand.
#[derive(Debug, Clone)]
pub struct Keymap {
    min_keycode: u8,
    per_keycode: usize,
    keysyms: Vec<Keysym>,
}

impl Keymap {
    pub fn from_mapping(min_keycode: u8, per_keycode: usize, keysyms: Vec<Keysym>) -> Keymap {
        Keymap {
            min_keycode,
            per_keycode,
            keysyms,
        }
    }

    /// Read the keyboard mapping of the server.
    pub fn load(x: &X) -> Result<Keymap, CliError> {
        let setup = x.conn.setup();
        let (min, max) = (setup.min_keycode, setup.max_keycode);
        let fail = |e: &dyn std::fmt::Display| {
            CliError::internal(format!("cannot read the keyboard mapping: {e}"))
        };
        let r = x
            .conn
            .get_keyboard_mapping(min, max - min + 1)
            .map_err(|e| fail(&e))?
            .reply()
            .map_err(|e| fail(&e))?;
        Ok(Keymap::from_mapping(
            min,
            usize::from(r.keysyms_per_keycode),
            r.keysyms,
        ))
    }

    fn column(&self, col: usize) -> impl Iterator<Item = (u8, Keysym)> + '_ {
        let per = self.per_keycode;
        let rows = if col < per {
            self.keysyms.len() / per
        } else {
            0
        };
        (0..rows).map(move |i| {
            (
                self.min_keycode.saturating_add(i as u8),
                self.keysyms[i * per + col],
            )
        })
    }

    /// Keycode producing `keysym`, and whether Shift is needed (column 1). Column 0 wins.
    pub fn lookup(&self, keysym: Keysym) -> Option<(u8, bool)> {
        if keysym == 0 {
            return None;
        }
        if let Some((kc, _)) = self.column(0).find(|(_, s)| *s == keysym) {
            return Some((kc, false));
        }
        self.column(1)
            .find(|(_, s)| *s == keysym)
            .map(|(kc, _)| (kc, true))
    }

    /// Like [`lookup`](Self::lookup) but with the `unknown_key` error of §9.3.
    pub fn resolve(&self, keysym: Keysym) -> Result<(u8, bool), CliError> {
        self.lookup(keysym).ok_or_else(|| {
            let name = keysym_name(keysym);
            CliError::new(
                ErrorCode::UnknownKey,
                format!("no keycode for keysym {name}"),
            )
            .details(json!({"name": name, "keysym": keysym}))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_printable_ascii_char_has_a_name() {
        for c in ' '..='~' {
            let name = keysym_name(c as Keysym);
            assert_eq!(
                keysym_from_name(&name),
                Some(c as Keysym),
                "{c:?} -> {name}"
            );
        }
        assert_eq!(keysym_from_name("exclam"), Some(0x21));
        assert_eq!(keysym_from_name("asciitilde"), Some(0x7e));
    }

    #[test]
    fn special_keys_and_aliases() {
        assert_eq!(keysym_from_name("Return"), Some(0xff0d));
        assert_eq!(keysym_from_name("enter"), Some(0xff0d));
        assert_eq!(keysym_from_name("ENTER"), Some(0xff0d));
        assert_eq!(keysym_from_name("esc"), Some(0xff1b));
        assert_eq!(keysym_from_name("Page_Up"), keysym_from_name("Prior"));
        assert_eq!(keysym_from_name("F1"), Some(0xffbe));
        assert_eq!(keysym_from_name("F24"), Some(0xffd5));
        assert_eq!(keysym_from_name("F25"), None);
        assert_eq!(keysym_from_name("F0"), None);
        assert_eq!(keysym_from_name("F01"), None);
        assert_eq!(keysym_from_name("KP_0"), Some(0xffb0));
        assert_eq!(keysym_from_name("KP_9"), Some(0xffb9));
        assert_eq!(keysym_from_name("KP_Enter"), Some(0xff8d));
        assert_eq!(keysym_from_name("return"), None); // case-sensitive
        assert_eq!(keysym_from_name("nosuchkey"), None);
        assert_eq!(keysym_from_name(""), None);
        assert_eq!(keysym_name(0xffbe), "F1");
        assert_eq!(keysym_name(0xffe9), "Alt_L");
        assert_eq!(keysym_name(0x1234), "0x1234");
    }

    #[test]
    fn combos() {
        assert_eq!(parse_combo("ctrl+s").unwrap(), (vec![0xffe3], 's' as u32));
        assert_eq!(
            parse_combo("Ctrl+SHIFT+Tab").unwrap(),
            (vec![0xffe3, SHIFT_L], 0xff09)
        );
        assert_eq!(parse_combo("alt+F4").unwrap(), (vec![0xffe9], 0xffc1));
        assert_eq!(
            parse_combo("super+plus").unwrap(),
            (vec![0xffeb], '+' as u32)
        );
        assert_eq!(parse_combo("Return").unwrap(), (vec![], 0xff0d));
        for bad in [
            "",
            "ctrl+",
            "+a",
            "ctrl++",
            "ctrl+nosuchkey",
            "hyper+a",
            "a+b",
        ] {
            let e = parse_combo(bad).unwrap_err();
            assert_eq!(e.code, ErrorCode::UnknownKey, "{bad}");
        }
        let e = parse_combo("ctrl+nosuchkey").unwrap_err();
        assert_eq!(e.details.unwrap()["name"], "nosuchkey");
        let e = parse_combo("hyper+a").unwrap_err();
        assert_eq!(e.details.unwrap()["name"], "hyper");
    }

    #[test]
    fn text_validation() {
        assert!(validate_text("").is_ok());
        assert!(validate_text("Hello, World! ~{}").is_ok());
        let e = validate_text("héllo").unwrap_err();
        assert_eq!(e.code, ErrorCode::UnsupportedCharacter);
        let d = e.details.unwrap();
        assert_eq!((&d["index"], &d["codepoint"]), (&1.into(), &0xe9.into()));
        assert!(validate_text("a\nb").is_err());
        assert!(validate_text("a\tb").is_err());
        assert!(validate_text("\u{7f}").is_err());
    }

    #[test]
    fn lookup_prefers_column_zero_and_flags_shift() {
        // keycodes 8..: [a A] [1 !] [Tab ISO_Left_Tab] [a 0] (second 'a' only as column 0)
        let km = Keymap::from_mapping(8, 2, vec![0x61, 0x41, 0x31, 0x21, 0xff09, 0xfe20, 0x61, 0]);
        assert_eq!(km.lookup(0x61), Some((8, false)));
        assert_eq!(km.lookup(0x41), Some((8, true)));
        assert_eq!(km.lookup(0x21), Some((9, true)));
        assert_eq!(km.lookup(0xfe20), Some((10, true)));
        assert_eq!(km.lookup(0xff09), Some((10, false)));
        assert_eq!(km.lookup(0x62), None);
        assert_eq!(km.lookup(0), None);
        let e = km.resolve(0x62).unwrap_err();
        assert_eq!(e.code, ErrorCode::UnknownKey);
        assert_eq!(e.message, "no keycode for keysym b");
    }
}
