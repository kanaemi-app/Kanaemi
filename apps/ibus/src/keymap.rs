//! The codes of the keys Kanaemi sends, as the keymap in use places them.
//!
//! The keymap comes as text in the format libxkbcommon writes. Only the
//! keys' names, their codes and the symbols of their layouts are read, here
//! rather than by libxkbcommon, so the engine needs no C library.

use std::collections::HashMap;
use std::fmt;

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

/// The keysyms that switch the layout for good: `ISO_Group_Lock` to
/// `ISO_Last_Group_Lock`.
fn switches_layout(keyval: u32) -> bool {
    (0xfe07..=0xfe0f).contains(&keyval)
}

/// The keysyms that switch the layout for a while: `ISO_Group_Latch` until
/// the next key, `ISO_Group_Shift` while it is held.
fn switches_layout_for_a_while(keyval: u32) -> bool {
    keyval == 0xfe06 || keyval == 0xff7e
}

/// The evdev code of each key Kanaemi sends, by keysym: as a keymap read
/// places them, or else as the usual layout does.
#[derive(Clone, Debug, Default)]
pub struct Codes {
    keymap: Option<Keymap>,
    /// The layout in use, as the keys typed tell it.
    layout: Option<usize>,
    /// Whether keys typed no longer tell the layout in use: they may be in
    /// one switched to for a while, and when that ends is not seen.
    unsure: bool,
}

/// The keysyms of each key, by evdev code, layout and level.
#[derive(Clone)]
struct Keymap {
    layouts: usize,
    keys: HashMap<u32, Vec<Vec<Option<u32>>>>,
}

impl fmt::Debug for Keymap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Keymap")
            .field("layouts", &self.layouts)
            .field("keys", &self.keys.len())
            .finish()
    }
}

impl Keymap {
    /// The keysyms `code` types in `layout`, at every level. A key with
    /// fewer layouts than the keymap wraps them, as XKB does by default.
    fn levels(&self, code: u32, layout: usize) -> Option<&[Option<u32>]> {
        let layouts = self.keys.get(&code)?;
        (!layouts.is_empty()).then(|| layouts[layout % layouts.len()].as_slice())
    }

    fn unshifted(&self, code: u32, layout: usize) -> Option<u32> {
        self.levels(code, layout)?.first().copied().flatten()
    }

    /// The lowest code that types `keyval` unshifted in each of `layouts`.
    fn code(&self, keyval: u32, layouts: &[usize]) -> Option<u32> {
        if layouts.is_empty() {
            return None;
        }
        self.keys
            .keys()
            .copied()
            .filter(|&code| {
                layouts
                    .iter()
                    .all(|&layout| self.unshifted(code, layout) == Some(keyval))
            })
            .min()
    }
}

impl Codes {
    /// The keys of `keymap` and the keysyms they type.
    pub fn read(keymap: &str) -> Self {
        let codes: HashMap<&str, u32> = section(keymap, "xkb_keycodes")
            .map(keycodes)
            .unwrap_or_default();
        let keys: HashMap<u32, Vec<Vec<Option<u32>>>> = section(keymap, "xkb_symbols")
            .into_iter()
            .flat_map(keys)
            .filter_map(|(name, entry)| {
                let code = codes.get(name)?.checked_sub(EVDEV_OFFSET)?;
                let layouts = layouts(entry)
                    .into_iter()
                    .map(|levels| levels.into_iter().map(keysym).collect())
                    .collect();
                Some((code, layouts))
            })
            .collect();
        // Text with no keys is no keymap. A keymap with keys but none
        // typing a keysym sent still places other symbols on the usual
        // codes, so those are not sent.
        let layouts = keys.values().map(Vec::len).max();
        Self {
            keymap: layouts.map(|layouts| Keymap { layouts, keys }),
            layout: None,
            unsure: false,
        }
    }

    /// Learns the layout in use from a key typed: the compositor tells it
    /// only to the client with the focus, which the engine never has. A key
    /// typing `keyval` in one layout only tells that layout; one typing it
    /// in several keeps the layout known if it is one of them.
    pub fn observe(&mut self, keyval: u32, keycode: u32) {
        let Some(keymap) = &self.keymap else {
            return;
        };
        if switches_layout(keyval) || switches_layout_for_a_while(keyval) {
            self.layout = None;
            self.unsure = switches_layout_for_a_while(keyval);
            return;
        }
        if self.unsure {
            return;
        }
        let typing: Vec<usize> = (0..keymap.layouts)
            .filter(|&layout| {
                keymap
                    .levels(keycode, layout)
                    .is_some_and(|levels| levels.contains(&Some(keyval)))
            })
            .collect();
        if typing.is_empty() || self.layout.is_some_and(|l| typing.contains(&l)) {
            return;
        }
        self.layout = match typing[..] {
            [layout] => Some(layout),
            _ => None,
        };
    }

    /// Forgets the layout in use, when it may have changed unseen.
    pub fn forget_layout(&mut self) {
        self.layout = None;
        self.unsure = false;
    }

    /// The code to send `keyval` with: of the key typing it unshifted in
    /// the layout in use, or, that unknown, in every layout. 0 when there
    /// is no such key, as a code of another key would type that key.
    pub fn get(&self, keyval: u32) -> u32 {
        let Some(keymap) = &self.keymap else {
            return kanaemi_linux::keys::keycode(keyval);
        };
        let layouts: Vec<usize> = match self.layout {
            Some(layout) => vec![layout],
            None => (0..keymap.layouts).collect(),
        };
        keymap.code(keyval, &layouts).unwrap_or(0)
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

/// The symbols of each of a key's layouts: the lists after `symbols[1]=`,
/// `symbols[2]=` (`symbols[Group1]=` in older writers), or else its bare
/// lists in order, those that do not follow `=` (`actions[1]= [ … ]`) or
/// index a name (`type[Group1]`).
fn layouts(entry: &str) -> Vec<Vec<&str>> {
    let named: Vec<(usize, Vec<&str>)> = entry
        .match_indices("symbols[")
        .filter_map(|(at, key)| {
            let (index, rest) = entry[at + key.len()..].split_once(']')?;
            let layout = index.trim_start_matches("Group").parse::<usize>().ok()?;
            let list = rest.trim_start().strip_prefix('=')?;
            Some((layout.checked_sub(1)?, list_in(list)))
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
            .map(|at| list_in(&entry[at..]))
            .collect();
    }
    let count = named
        .iter()
        .map(|(layout, _)| layout + 1)
        .max()
        .unwrap_or(0);
    let mut layouts = vec![Vec::new(); count];
    for (layout, symbols) in named {
        layouts[layout] = symbols;
    }
    layouts
}

/// The symbols of the list `text` starts with: `[ BackSpace, … ]`.
fn list_in(text: &str) -> Vec<&str> {
    let Some(open) = text.find('[') else {
        return Vec::new();
    };
    let list = &text[open + 1..];
    let close = list.find(']').unwrap_or(list.len());
    list[..close].split(',').map(str::trim).collect()
}

/// The keysym `symbol` is: by its number (`0xff08`), as Mutter writes every
/// symbol, or by its name for the keysyms Kanaemi sends.
fn keysym(symbol: &str) -> Option<u32> {
    match symbol.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => NAMES
            .iter()
            .find(|(name, _)| *name == symbol)
            .map(|(_, keysym)| *keysym),
    }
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

    const TAB: u32 = 0xff09;
    const APOSTROPHE: u32 = 0x27;
    const QUOTEDBL: u32 = 0x22;
    const BRACKETRIGHT: u32 = 0x5d;
    const LOWER_A: u32 = 0x61;
    const ISO_NEXT_GROUP: u32 = 0xfe08;

    /// `NICOLA` as Mutter sends it, with a key both layouts type `a` with.
    const NICOLA_BY_NUMBER: &str = "xkb_keymap {
xkb_keycodes \"evdev_aliases(qwerty)\" {
\t<BKSP> = 22;
\t<TAB> = 23;
\t<AC01> = 38;
\t<AC11> = 48;
};

xkb_symbols \"pc_us_jp(nicola_f_bs)_inet(evdev)\" {
\tname[1]=\"English (US)\";
\tname[2]=\"Japanese (NICOLA-F, BackSpace)\";
\tkey <BKSP> {
\t\tsymbols[1]= [ 0xff08, 0xff08 ],
\t\tsymbols[2]= [ 0x5d, 0x7d ]
\t};
\tkey <TAB> {\t[ 0xff09, 0xfe20 ], [ 0xff09, 0xfe20 ] };
\tkey <AC01> {\t[ 0x61, 0x41 ] };
\tkey <AC11> {
\t\tsymbols[1]= [ 0x27, 0x22 ],
\t\tsymbols[2]= [ 0xff08, 0xff08 ]
\t};
};

};
";

    #[test]
    fn until_a_key_tells_the_layout_only_keys_in_place_in_every_layout_have_codes() {
        let codes = Codes::read(NICOLA_BY_NUMBER);
        assert_eq!(codes.get(BACKSPACE), 0);
        assert_eq!(codes.get(TAB), 23 - 8);
    }

    #[test]
    fn a_key_typed_as_only_one_layout_types_it_tells_that_layout() {
        let mut codes = Codes::read(NICOLA_BY_NUMBER);
        codes.observe(APOSTROPHE, 48 - 8);
        assert_eq!(codes.get(BACKSPACE), 22 - 8);
        codes.observe(BRACKETRIGHT, 22 - 8);
        assert_eq!(codes.get(BACKSPACE), 48 - 8);
    }

    #[test]
    fn a_key_typed_on_another_level_tells_the_layout_too() {
        let mut codes = Codes::read(NICOLA_BY_NUMBER);
        codes.observe(QUOTEDBL, 48 - 8);
        assert_eq!(codes.get(BACKSPACE), 22 - 8);
    }

    #[test]
    fn a_key_every_layout_types_alike_keeps_the_layout_known() {
        let mut codes = Codes::read(NICOLA_BY_NUMBER);
        codes.observe(BRACKETRIGHT, 22 - 8);
        codes.observe(LOWER_A, 38 - 8);
        assert_eq!(codes.get(BACKSPACE), 48 - 8);
    }

    #[test]
    fn a_key_the_keymap_does_not_have_tells_nothing() {
        let mut codes = Codes::read(NICOLA_BY_NUMBER);
        codes.observe(BRACKETRIGHT, 22 - 8);
        codes.observe(APOSTROPHE, 0);
        assert_eq!(codes.get(BACKSPACE), 48 - 8);
    }

    #[test]
    fn a_key_switching_the_layout_forgets_it() {
        let mut codes = Codes::read(NICOLA_BY_NUMBER);
        codes.observe(APOSTROPHE, 48 - 8);
        codes.observe(ISO_NEXT_GROUP, 50 - 8);
        assert_eq!(codes.get(BACKSPACE), 0);
    }

    const ISO_GROUP_LATCH: u32 = 0xfe06;
    const ISO_GROUP_SHIFT: u32 = 0xff7e;

    #[test]
    fn a_key_typed_in_a_layout_latched_or_shifted_to_tells_nothing() {
        for switch in [ISO_GROUP_LATCH, ISO_GROUP_SHIFT] {
            let mut codes = Codes::read(NICOLA_BY_NUMBER);
            codes.observe(switch, 50 - 8);
            codes.observe(BRACKETRIGHT, 22 - 8);
            assert_eq!(codes.get(BACKSPACE), 0);
        }
    }

    #[test]
    fn after_a_layout_is_switched_to_for_good_keys_tell_it_again() {
        let mut codes = Codes::read(NICOLA_BY_NUMBER);
        codes.observe(ISO_GROUP_LATCH, 50 - 8);
        codes.observe(ISO_NEXT_GROUP, 50 - 8);
        codes.observe(BRACKETRIGHT, 22 - 8);
        assert_eq!(codes.get(BACKSPACE), 48 - 8);
    }

    #[test]
    fn once_the_layout_is_forgotten_keys_tell_it_again() {
        let mut codes = Codes::read(NICOLA_BY_NUMBER);
        codes.observe(ISO_GROUP_SHIFT, 50 - 8);
        codes.forget_layout();
        codes.observe(BRACKETRIGHT, 22 - 8);
        assert_eq!(codes.get(BACKSPACE), 48 - 8);
    }

    #[test]
    fn a_layout_forgotten_is_unknown_again() {
        let mut codes = Codes::read(NICOLA_BY_NUMBER);
        codes.observe(APOSTROPHE, 48 - 8);
        codes.forget_layout();
        assert_eq!(codes.get(BACKSPACE), 0);
    }

    #[test]
    fn with_no_keymap_read_a_key_typed_changes_no_code() {
        let mut codes = Codes::default();
        codes.observe(APOSTROPHE, 48 - 8);
        assert_eq!(codes.get(BACKSPACE), 14);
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
