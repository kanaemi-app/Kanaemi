//! The codes of the keys Kanaemi sends, as the keymap in use places them.
//!
//! The keymap comes as text in the format libxkbcommon writes. Only the
//! keys' names, their codes and the first symbol of their first layout are
//! read, here rather than by libxkbcommon, so the engine needs no C library.

use std::collections::HashMap;

/// The keysyms Kanaemi sends, by the names a keymap gives them.
const NAMES: [(&str, u32); 19] = [
    ("BackSpace", 0xff08),
    ("Tab", 0xff09),
    ("Return", 0xff0d),
    ("Escape", 0xff1b),
    ("space", 0x0020),
    ("Delete", 0xffff),
    ("Left", 0xff51),
    ("Up", 0xff52),
    ("Right", 0xff53),
    ("Down", 0xff54),
    ("Home", 0xff50),
    ("End", 0xff57),
    ("Prior", 0xff55),
    ("Next", 0xff56),
    ("Henkan_Mode", 0xff23),
    ("Muhenkan", 0xff22),
    ("Eisu_toggle", 0xff30),
    ("Hiragana_Katakana", 0xff27),
    ("Zenkaku_Hankaku", 0xff2a),
];

/// XKB numbers a key 8 past its evdev code.
const EVDEV_OFFSET: u32 = 8;

/// The evdev code of each key Kanaemi sends, by keysym: as a keymap read
/// places them, or else as the usual layout does.
#[derive(Clone, Debug, Default)]
pub struct Codes(Option<HashMap<u32, u32>>);

impl Codes {
    /// The keys of `keymap` that type, unshifted in every one of its
    /// layouts, a keysym Kanaemi sends. The compositor tells the layout in
    /// use only to the client with the focus, which the engine never has,
    /// so a key that types another symbol in some layout is not used: sent
    /// there, it would type that symbol.
    pub fn read(keymap: &str) -> Self {
        let codes: HashMap<&str, u32> = section(keymap, "xkb_keycodes")
            .map(keycodes)
            .unwrap_or_default();
        let keys: Vec<(u32, Vec<Option<u32>>)> = section(keymap, "xkb_symbols")
            .into_iter()
            .flat_map(keys)
            .filter_map(|(name, entry)| {
                let code = codes.get(name)?.checked_sub(EVDEV_OFFSET)?;
                let symbols = layouts(entry)
                    .into_iter()
                    .map(|symbol| symbol.and_then(keysym))
                    .collect();
                Some((code, symbols))
            })
            .collect();
        // Text with no keys is no keymap. A keymap with keys but none
        // typing a keysym sent still places other symbols on the usual
        // codes, so those are not sent.
        let count = keys.iter().map(|(_, symbols)| symbols.len()).max();
        if count.is_none() {
            return Self::default();
        }
        let mut found: HashMap<u32, u32> = HashMap::new();
        for (code, symbols) in keys {
            let Some(&Some(keysym)) = symbols.first() else {
                continue;
            };
            // A key with fewer layouts than the keymap wraps them, as XKB
            // does by default.
            let everywhere = (0..count.unwrap_or(0))
                .all(|layout| symbols[layout % symbols.len()] == Some(keysym));
            if everywhere {
                found
                    .entry(keysym)
                    .and_modify(|c| *c = (*c).min(code))
                    .or_insert(code);
            }
        }
        Self(Some(found))
    }

    /// The code to send `keyval` with; 0 when the keymap read has no key
    /// for it, as a code of another key would type that key instead.
    pub fn get(&self, keyval: u32) -> u32 {
        match &self.0 {
            Some(codes) => codes.get(&keyval).copied().unwrap_or(0),
            None => kanaemi_linux::keys::keycode(keyval),
        }
    }
}

/// The body of the section of `keymap` that starts a line with `kind`.
fn section<'a>(keymap: &'a str, kind: &str) -> Option<&'a str> {
    let (start, _) = keymap
        .match_indices(kind)
        .find(|(at, _)| *at == 0 || keymap[..*at].ends_with('\n'))?;
    let rest = &keymap[start..];
    let open = rest.find('{')? + 1;
    let close = rest.find("\n};")?;
    rest.get(open..close)
}

/// The code of each key name in an `xkb_keycodes` body: `<ESC> = 9;`.
fn keycodes(body: &str) -> HashMap<&str, u32> {
    body.lines()
        .filter_map(|line| {
            let (name, code) = line.trim().strip_prefix('<')?.split_once('>')?;
            let code = code.trim().strip_prefix('=')?.trim().strip_suffix(';')?;
            Some((name, code.trim().parse().ok()?))
        })
        .collect()
}

/// Each `key <NAME> { … }` of an `xkb_symbols` body, by name.
fn keys(body: &str) -> impl Iterator<Item = (&str, &str)> {
    body.split("key <").skip(1).filter_map(|key| {
        let (name, rest) = key.split_once('>')?;
        let open = rest.find('{')? + 1;
        let close = rest.find('}')?;
        Some((name, rest.get(open..close)?))
    })
}

/// The first symbol of each of a key's layouts: the lists after
/// `symbols[1]=`, `symbols[2]=` (`symbols[Group1]=` in older writers), or
/// else its bare lists in order, those that do not follow `=`
/// (`actions[1]= [ … ]`) or index a name (`type[Group1]`).
fn layouts(entry: &str) -> Vec<Option<&str>> {
    let named: Vec<(usize, Option<&str>)> = entry
        .match_indices("symbols[")
        .filter_map(|(at, key)| {
            let (index, rest) = entry[at + key.len()..].split_once(']')?;
            let layout = index.trim_start_matches("Group").parse::<usize>().ok()?;
            let list = rest.trim_start().strip_prefix('=')?;
            Some((layout.checked_sub(1)?, first_in(list)))
        })
        .collect();
    if named.is_empty() {
        return entry
            .match_indices('[')
            .map(|(at, _)| at)
            .filter(|&at| {
                !entry[..at]
                    .trim_end()
                    .ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '=')
            })
            .map(|at| first_in(&entry[at..]))
            .collect();
    }
    let count = named
        .iter()
        .map(|(layout, _)| layout + 1)
        .max()
        .unwrap_or(0);
    let mut layouts = vec![None; count];
    for (layout, symbol) in named {
        layouts[layout] = symbol;
    }
    layouts
}

/// The first symbol of the list `text` starts with: `[ BackSpace, … ]`.
fn first_in(text: &str) -> Option<&str> {
    let list = &text[text.find('[')? + 1..];
    let close = list.find(']')?;
    list[..close].split(',').next().map(str::trim)
}

/// The keysym Kanaemi sends that `symbol` names, by its name or by its
/// number (`0xff08`), as libxkbcommon writes it when asked for no names.
fn keysym(symbol: &str) -> Option<u32> {
    let number = symbol
        .strip_prefix("0x")
        .and_then(|hex| u32::from_str_radix(hex, 16).ok());
    NAMES
        .iter()
        .find(|(name, keysym)| Some(*keysym) == number || *name == symbol)
        .map(|(_, keysym)| *keysym)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ESCAPE: u32 = 0xff1b;
    const BACKSPACE: u32 = 0xff08;
    const LEFT: u32 = 0xff51;
    const RIGHT: u32 = 0xff53;
    const HOME: u32 = 0xff50;
    const HENKAN: u32 = 0xff23;

    /// A keymap as libxkbcommon writes it, with Escape and Caps Lock
    /// swapped, and Left and Right swapped in the second layout only. A key
    /// with one layout types the same in the second.
    const SWAPPED: &str = r#"xkb_keymap {
xkb_keycodes "evdev_aliases(qwerty)" {
	minimum = 8;
	maximum = 709;
	<ESC>                = 9;
	<BKSP>               = 22;
	<CAPS>               = 66;
	<HOME>               = 110;
	<LEFT>               = 113;
	<RGHT>               = 114;
	alias <ALGR>         = <RALT>;
};

xkb_types "complete" {
	type "ONE_LEVEL" {
		modifiers= none;
		level_name[1]= "Any";
	};
};

xkb_symbols "pc_us_jp_inet(evdev)_caps(swapescape)" {
	name[1]="English (US)";
	name[2]="Japanese";
	key <ESC>                {	[       Caps_Lock ] };
	key <BKSP>               {	[       BackSpace,       BackSpace ] };
	key <CAPS>               {
		type= "ONE_LEVEL",
		symbols[1]= [          Escape ]
	};
	key <HOME>               {
		type[Group1]= "ONE_LEVEL",
		symbols[Group1]= [            Home ]
	};
	key <LEFT>               {	[            Left ], [           Right ] };
	key <RGHT>               {	[           Right ], [            Left ] };
	modifier_map Lock { <ESC> };
};

};
"#;

    #[test]
    fn a_key_is_found_where_the_keymap_places_it() {
        let codes = Codes::read(SWAPPED);
        assert_eq!(codes.get(ESCAPE), 66 - 8);
        assert_eq!(codes.get(BACKSPACE), 22 - 8);
        assert_eq!(codes.get(HOME), 110 - 8);
    }

    #[test]
    fn a_key_another_layout_moves_has_no_code() {
        let codes = Codes::read(SWAPPED);
        assert_eq!(codes.get(LEFT), 0);
        assert_eq!(codes.get(RIGHT), 0);
    }

    /// The first layout US, the second Japanese NICOLA with BackSpace on
    /// the key US types an apostrophe with, as libxkbcommon writes keys
    /// whose layouts differ in type.
    const NICOLA: &str = r#"xkb_keymap {
xkb_keycodes "evdev_aliases(qwerty)" {
	<BKSP>               = 22;
	<TAB>                = 23;
	<AC11>               = 48;
};

xkb_symbols "pc_us_jp(nicola_f_bs)_inet(evdev)" {
	name[1]="English (US)";
	name[2]="Japanese (NICOLA-F, BackSpace)";
	key <BKSP>               {
		symbols[1]= [       BackSpace,       BackSpace ],
		symbols[2]= [    bracketright,      braceright ]
	};
	key <TAB>                {
		symbols[1]= [             Tab,    ISO_Left_Tab ],
		symbols[2]= [             Tab,    ISO_Left_Tab ]
	};
	key <AC11>               {
		symbols[1]= [      apostrophe,        quotedbl ],
		symbols[2]= [       BackSpace,       BackSpace ]
	};
};

};
"#;

    #[test]
    fn a_key_in_place_in_every_layout_is_found() {
        assert_eq!(Codes::read(NICOLA).get(0xff09), 23 - 8);
    }

    #[test]
    fn a_keysym_no_one_key_types_in_every_layout_has_no_code() {
        assert_eq!(Codes::read(NICOLA).get(BACKSPACE), 0);
    }

    /// A keymap as Mutter sends it: the symbols by number, not by name.
    const BY_NUMBER: &str = "xkb_keymap {
xkb_keycodes \"evdev_aliases(qwerty)\" {
\tminimum = 8;
\tmaximum = 709;
\t<ESC> = 9;
\t<BKSP> = 22;
\t<CAPS> = 66;
};

xkb_symbols \"pc_us_inet(evdev)_caps(swapescape)\" {
\tname[1]=\"English (US)\";
\tkey <ESC> {\t[ 0xffe5 ] };
\tkey <BKSP> {\t[ 0xff08, 0xff08 ] };
\tkey <CAPS> {
\t\ttype= \"ONE_LEVEL\",
\t\tsymbols[1]= [ 0xff1b ]
\t};
};

};
";

    #[test]
    fn a_symbol_written_by_number_is_read() {
        let codes = Codes::read(BY_NUMBER);
        assert_eq!(codes.get(ESCAPE), 66 - 8);
        assert_eq!(codes.get(BACKSPACE), 22 - 8);
    }

    #[test]
    fn a_key_the_keymap_does_not_have_has_no_code() {
        assert_eq!(Codes::read(SWAPPED).get(HENKAN), 0);
    }

    #[test]
    fn with_no_keymap_read_the_codes_are_those_of_the_usual_layout() {
        let codes = Codes::default();
        assert_eq!(codes.get(ESCAPE), 1);
        assert_eq!(codes.get(BACKSPACE), 14);
    }

    #[test]
    fn text_with_no_keys_is_no_keymap() {
        assert_eq!(Codes::read("").get(BACKSPACE), 14);
    }

    #[test]
    fn a_keymap_with_none_of_the_keys_sent_has_no_code_for_them() {
        let keymap = "xkb_keymap {
xkb_keycodes \"evdev\" {
\t<BKSP> = 22;
};

xkb_symbols \"x_on_backspace\" {
\tkey <BKSP> {\t[ 0x78, 0x58 ] };
};

};
";
        assert_eq!(Codes::read(keymap).get(BACKSPACE), 0);
    }
}
