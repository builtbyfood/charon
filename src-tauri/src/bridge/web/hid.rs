//! Characters and key names → USB HID keys (Send text, `desktop_type`, `desktop_key`).
//! The layout is the one set on the *server*: a report says which key, not which
//! character. Pure.

use super::keys::Tap;
use anyhow::{bail, Result};

const CTRL: u8 = 1;
const SHIFT: u8 = 2;
const ALT: u8 = 4;
const WIN: u8 = 8;
const ALTGR: u8 = 64;
const ENTER: u8 = 0x28;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Layout {
    #[default]
    Us,
    Uk,
}

impl Layout {
    /// Unknown names are an error: a wrong layout types wrong characters.
    pub fn parse(name: Option<&str>) -> Result<Self> {
        Ok(match name.unwrap_or("us") {
            "us" => Self::Us,
            "uk" => Self::Uk,
            other => bail!("unknown keyboard layout {other:?}"),
        })
    }

    /// (modifiers, key), or None if one key press can't make it.
    fn key(self, c: char) -> Option<(u8, u8)> {
        if self == Self::Uk {
            match c {
                '"' => return Some((SHIFT, 0x1f)),
                '@' => return Some((SHIFT, 0x34)),
                '£' => return Some((SHIFT, 0x20)),
                '#' => return Some((0, 0x32)),
                '~' => return Some((SHIFT, 0x32)),
                '\\' => return Some((0, 0x64)),
                '|' => return Some((SHIFT, 0x64)),
                '¬' => return Some((SHIFT, 0x35)),
                '€' => return Some((ALTGR, 0x21)),
                _ => {}
            }
        }
        // Key 0x2d and up in order: unshifted, shifted. 0x32 is not on a US keyboard.
        const SYMBOLS: [(u8, char, char); 11] = [
            (0x2d, '-', '_'),
            (0x2e, '=', '+'),
            (0x2f, '[', '{'),
            (0x30, ']', '}'),
            (0x31, '\\', '|'),
            (0x33, ';', ':'),
            (0x34, '\'', '"'),
            (0x35, '`', '~'),
            (0x36, ',', '<'),
            (0x37, '.', '>'),
            (0x38, '/', '?'),
        ];
        Some(match c {
            'a'..='z' => (0, c as u8 - b'a' + 4),
            'A'..='Z' => (SHIFT, c as u8 - b'A' + 4),
            '1'..='9' => (0, c as u8 - b'1' + 0x1e),
            '0' => (0, 0x27),
            '\n' => (0, ENTER),
            '\t' => (0, 0x2b),
            ' ' => (0, 0x2c),
            _ => {
                if let Some(i) = "!@#$%^&*()".find(c) {
                    return Some((SHIFT, 0x1e + i as u8));
                }
                let (k, plain, _) = *SYMBOLS.iter().find(|s| s.1 == c || s.2 == c)?;
                (if plain == c { 0 } else { SHIFT }, k)
            }
        })
    }
}

/// A text as key presses.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub taps: Vec<Tap>,
    /// Each is an Enter.
    pub newlines: usize,
    /// Characters the layout has no key for, each once, in order.
    pub unsupported: Vec<char>,
}

pub fn plan(text: &str, layout: Layout) -> Plan {
    let mut p = Plan::default();
    let mut last = '\0';
    for c in text.chars() {
        // \r\n and a lone \r are one Enter.
        let was = std::mem::replace(&mut last, c);
        let c = match c {
            '\n' if was == '\r' => continue,
            '\r' => '\n',
            c => c,
        };
        match layout.key(c) {
            Some((mods, key)) => {
                p.newlines += usize::from(c == '\n');
                p.taps.push(Tap {
                    mods,
                    key,
                    after: 0,
                });
            }
            None if !p.unsupported.contains(&c) => p.unsupported.push(c),
            None => {}
        }
    }
    p
}

/// `desktop::parse_combo`'s key names as one press.
pub fn combo(keys: &[String], layout: Layout) -> Result<Tap> {
    let (mut mods, mut key) = (0, 0);
    for k in keys {
        let f = k.strip_prefix('f').and_then(|n| n.parse::<u8>().ok());
        let mut chars = k.chars();
        let one = chars.next().filter(|_| chars.next().is_none());
        key = match (k.as_str(), f, one) {
            ("ctrl", ..) => {
                mods |= CTRL;
                continue;
            }
            ("shift", ..) => {
                mods |= SHIFT;
                continue;
            }
            ("alt", ..) => {
                mods |= ALT;
                continue;
            }
            ("win", ..) => {
                mods |= WIN;
                continue;
            }
            ("enter", ..) => ENTER,
            ("esc", ..) => 0x29,
            ("backspace", ..) => 0x2a,
            ("tab", ..) => 0x2b,
            ("space", ..) => 0x2c,
            ("capslock", ..) => 0x39,
            ("printscreen", ..) => 0x46,
            ("scrolllock", ..) => 0x47,
            ("pause", ..) => 0x48,
            ("insert", ..) => 0x49,
            ("home", ..) => 0x4a,
            ("pageup", ..) => 0x4b,
            ("del", ..) => 0x4c,
            ("end", ..) => 0x4d,
            ("pagedown", ..) => 0x4e,
            ("right", ..) => 0x4f,
            ("left", ..) => 0x50,
            ("down", ..) => 0x51,
            ("up", ..) => 0x52,
            ("numlock", ..) => 0x53,
            ("menu", ..) => 0x65,
            (_, Some(n @ 1..=12), _) => 0x3a + n - 1,
            (_, Some(n @ 13..=24), _) => 0x68 + n - 13,
            (_, _, Some(c)) => match layout.key(c) {
                Some((m, key)) => {
                    mods |= m;
                    key
                }
                None => bail!("this keyboard layout has no key for {c:?}"),
            },
            // Not a server power button either: that is not a key.
            _ => bail!("the console has no {k:?} key"),
        };
    }
    Ok(Tap {
        mods,
        key,
        after: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a US keyboard types for a key, written down separately from the table.
    fn us(mods: u8, key: u8) -> char {
        let plain = b"abcdefghijklmnopqrstuvwxyz1234567890\n\x1b\x08\t -=[]\\#;'`,./";
        let shifted = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ!@#$%^&*()\n\x1b\x08\t _+{}|~:\"~<>?";
        let i = key as usize - 4;
        match mods {
            0 => plain[i] as char,
            SHIFT => shifted[i] as char,
            _ => panic!("modifiers {mods}"),
        }
    }

    #[test]
    fn every_printable_us_character_comes_back() {
        let text: String = (' '..='~').chain(['\t', '\n']).collect();
        let p = plan(&text, Layout::Us);
        assert!(p.unsupported.is_empty(), "{:?}", p.unsupported);
        let back: String = p.taps.iter().map(|t| us(t.mods, t.key)).collect();
        assert_eq!(back, text);
        assert!(p.taps.iter().all(|t| t.key != 0x32 && t.after == 0));
        assert_eq!(p.newlines, 1);
    }

    #[test]
    fn uk_differs_where_it_should() {
        let k = |c| Layout::Uk.key(c).unwrap();
        assert_eq!(k('"'), (SHIFT, 0x1f)); // shift+2
        assert_eq!(k('@'), (SHIFT, 0x34)); // shift+'
        assert_eq!(k('£'), (SHIFT, 0x20));
        assert_eq!((k('#'), k('~')), ((0, 0x32), (SHIFT, 0x32)));
        assert_eq!((k('\\'), k('|')), ((0, 0x64), (SHIFT, 0x64)));
        let all: Vec<_> = (' '..='~').map(k).collect();
        let mut unique = all.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), all.len(), "no two characters on one key");
        assert!(Layout::parse(Some("klingon")).is_err());
        assert_eq!(Layout::parse(None).unwrap(), Layout::Us);
    }

    #[test]
    fn newlines_and_unsupported() {
        let p = plan("a\r\nb\rc\n\né€é", Layout::Us);
        assert_eq!(p.newlines, 4);
        assert_eq!(p.taps.len(), 7);
        assert_eq!(p.unsupported, ['é', '€']);
        assert_eq!(plan("", Layout::Us), Plan::default());
    }

    #[test]
    fn combos() {
        let c = |s: &str| {
            let t = combo(&crate::desktop::parse_combo(s).unwrap(), Layout::Us).unwrap();
            (t.mods, t.key)
        };
        assert_eq!(c("ctrl+alt+del"), (CTRL | ALT, 0x4c));
        assert_eq!(c("enter"), (0, ENTER));
        assert_eq!(c("f9"), (0, 0x42));
        assert_eq!(c("f12"), (0, 0x45));
        assert_eq!(c("f13"), (0, 0x68));
        assert_eq!(c("f"), (0, 9));
        assert_eq!(c("ctrl+c"), (CTRL, 6));
        assert_eq!(c("ctrl++"), (CTRL | SHIFT, 0x2e));
        assert_eq!(c("win"), (WIN, 0));
        let power = combo(&["power".into()], Layout::Us);
        assert!(power.is_err(), "no virtual power");
    }
}
