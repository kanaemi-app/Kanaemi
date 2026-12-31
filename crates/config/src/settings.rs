//! Reads the settings file into the core's configuration.
//!
//! Everything not written, or written in a way that cannot be read, keeps its
//! default; each item that could not be read is reported so the settings app
//! can show it and the IME can log it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use kanaemi_core::{
    Action, Binding, Bindings, Chord, Config, Gesture, Key, Mode, Modifiers, Os, Remap, RomajiTable,
};
use toml::{Table, Value};

use crate::folder::{file_path, kept_for_else, place, stays_inside};
use crate::keys::{MODES, Scene, format_action, is_modifier, sendable};
use crate::{
    APPLICATION_TABLE, BUILTIN_PREFIX, DICTIONARY_DIR, DictionarySource, FILE_NAME, Files,
    REGISTRATION_TABLE, UNBOUND, builtin_dictionary, default_romaji_table, mode_table, os_table,
    parse_action, parse_binding_key, parse_chord, read_romaji_table,
};

/// The name the dictionary list gives the user custom dictionary.
pub const USER_CUSTOM: &str = "custom";

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub config: Config,
    /// The dictionaries as listed; `None` when no list is written.
    pub dictionaries: Option<Vec<DictionarySource>>,
    pub files: Files,
    /// The romaji tables as written, bundled names and file names; `None`
    /// when the default stack is used.
    pub romaji_tables: Option<Vec<String>>,
    /// The port to take requests from other programs on; `None` takes none.
    pub control_port: Option<u16>,
    /// Whether candidates are ranked with the ranking model, until toggled.
    pub ranking_model: bool,
    /// How much the base model counts a candidate's own commits in the
    /// field, from 0 to 1, over what the context model says; `None` leaves
    /// it to the context model.
    pub history_scale: Option<f32>,
    /// What the context model's score is multiplied by, 0 or more; 1 as
    /// trained.
    pub context_strength: f32,
    /// The functions not to use, as the functions folder names them, or with
    /// [`BUILTIN_PREFIX`] for a built-in one.
    pub disabled_functions: Vec<String>,
    /// What the application table and the OS tables inside it write, every
    /// OS's alike, where [`Config::bindings`] has only what the running OS
    /// sends.
    pub application_tables: ApplicationTables,
    /// What the registration table and the mode tables inside it write,
    /// where [`Config::bindings`] has what each mode binds.
    pub registration_tables: RegistrationTables,
}

/// A line of a scene's bindings table: the key, how it is pressed, and its
/// action, or `None` where the line takes the binding out.
pub type BindingLine = (Chord, Gesture, Option<Action>);

/// What the registration table and its mode tables write, as written: each
/// key that can be read, pressed so, once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RegistrationTables {
    /// The table for both modes.
    pub shared: Vec<BindingLine>,
    /// The table of each mode that writes one, written over the shared one.
    pub modes: HashMap<Mode, Vec<BindingLine>>,
}

/// What the application table and its OS tables write, as written: each key
/// that can be read, once, with the key it is sent as, or `None` where a
/// table takes the remap off.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApplicationTables {
    /// The table for every OS.
    pub shared: Vec<(Chord, Option<Chord>)>,
    /// The table of each OS that writes one, written over the shared one.
    pub os: HashMap<Os, Vec<(Chord, Option<Chord>)>>,
}

/// An item that could not be read, named by its path in the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub item: String,
    pub kind: ProblemKind,
}

/// Why an item could not be read. A kind rather than a sentence, so that
/// the settings app can say it in the user's words while logs stay English.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProblemKind {
    /// The file is not TOML; the parser's message.
    Syntax(String),
    UnknownItem,
    NotATable,
    NotStrings,
    NotAString,
    NotABool,
    /// A mark must be a non-empty string on one line.
    BadMark,
    UnknownKey(String),
    UnknownModifier(String),
    RomajiUnreadable {
        table: String,
        error: String,
    },
    /// Line numbers, from 1, of a romaji table that could not be read. The
    /// table's other lines are used.
    RomajiInvalidLines {
        table: String,
        lines: Vec<usize>,
    },
    /// A modifier key is passed on to the application as it is, so it
    /// cannot be sent as another key.
    ModifierKey,
    /// A number of milliseconds is a whole number above 0.
    NotAPositiveInteger,
    /// A port is a whole number from 1 to 65535.
    NotAPort,
    /// A share is a number from 0 to 1.
    NotAShare,
    /// A factor is a number of 0 or more.
    NotAFactor,
    /// Keys used while typing are bound to an action written `@name`.
    UnknownAction(String),
    /// An action that means nothing where it is bound.
    ActionNotHere(String),
    /// An action that cannot be bound to a key held down.
    ActionNotHeld(String),
    /// Only named keys can be sent to the application.
    NotSendable,
    /// A file named by a path that leaves its folder: absolute, or going up
    /// with `..`.
    OutsideFolder(String),
    /// A path that names no file: empty, or under a home folder there is
    /// none of.
    NotAFile,
    /// A path where the settings folder keeps something else, or where the
    /// other file with typed words is.
    KeptForElse,
    UnknownBuiltinDictionary(String),
    /// A key bound to paste that the applications of the running OS paste
    /// with themselves, outside the text to register. The binding is kept.
    PastedByApplication,
}

impl std::fmt::Display for ProblemKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Syntax(message) => write!(f, "not TOML: {message}"),
            Self::UnknownItem => write!(f, "unknown item"),
            Self::NotATable => write!(f, "not a table"),
            Self::NotStrings => write!(f, "not a list of strings"),
            Self::NotAString => write!(f, "not a string"),
            Self::NotABool => write!(f, "not true or false"),
            Self::BadMark => write!(f, "not a non-empty string on one line"),
            Self::UnknownKey(key) => write!(f, "unknown key {key}"),
            Self::UnknownModifier(name) => write!(f, "unknown modifier {name}"),
            Self::RomajiUnreadable { table, error } => write!(f, "{table}: {error}"),
            Self::RomajiInvalidLines { table, lines } => {
                write!(f, "{table}: invalid lines {lines:?}")
            }
            Self::ModifierKey => write!(f, "a modifier key cannot be sent as another key"),
            Self::NotAPositiveInteger => write!(f, "not a whole number above 0"),
            Self::NotAPort => write!(f, "not a whole number from 1 to 65535"),
            Self::NotAShare => write!(f, "not a number from 0 to 1"),
            Self::NotAFactor => write!(f, "not a number of 0 or more"),
            Self::UnknownAction(name) => write!(f, "unknown action {name}"),
            Self::ActionNotHere(name) => write!(f, "{name} does nothing here"),
            Self::ActionNotHeld(name) => write!(f, "{name} cannot be bound to a key held"),
            Self::NotSendable => write!(f, "only named keys can be sent to the application"),
            Self::OutsideFolder(name) => write!(f, "{name} is outside its folder"),
            Self::NotAFile => write!(f, "names no file"),
            Self::KeptForElse => write!(f, "the settings folder keeps something else there"),
            Self::UnknownBuiltinDictionary(name) => write!(f, "no built-in dictionary {name}"),
            Self::PastedByApplication => {
                write!(f, "applications paste on this key themselves")
            }
        }
    }
}

impl Settings {
    /// `dir` is the settings folder. Dictionary and romaji table files are
    /// named by their place in its dictionaries and romaji folders.
    pub fn load(text: impl AsRef<str>, dir: impl AsRef<Path>) -> (Self, Vec<Problem>) {
        let mut reader = Reader {
            settings: Settings {
                config: Config {
                    romaji: default_romaji_table(),
                    ..Config::default()
                },
                dictionaries: None,
                files: Files::in_folder(dir.as_ref()),
                romaji_tables: None,
                control_port: None,
                ranking_model: true,
                history_scale: None,
                context_strength: 1.0,
                disabled_functions: Vec::new(),
                application_tables: ApplicationTables::default(),
                registration_tables: RegistrationTables::default(),
            },
            problems: Vec::new(),
            dir: dir.as_ref(),
        };
        match text.as_ref().parse::<Table>() {
            Ok(table) => reader.read(table),
            Err(error) => {
                reader.problem(FILE_NAME, ProblemKind::Syntax(error.message().to_owned()))
            }
        }
        (reader.settings, reader.problems)
    }
}

/// The key the applications of `os` paste with themselves, whatever the IME
/// makes of it: a macOS application takes Cmd+V from its menu before the IME
/// sees it, or even after the IME has taken it.
pub fn pasted_by_application(os: Option<Os>) -> Option<Chord> {
    (os == Some(Os::MacOs)).then_some(Chord {
        key: Key::Char('v'),
        mods: Modifiers {
            cmd: true,
            ..Modifiers::default()
        },
    })
}

struct Reader<'a> {
    settings: Settings,
    problems: Vec<Problem>,
    dir: &'a Path,
}

impl Reader<'_> {
    fn problem(&mut self, item: impl Into<String>, kind: ProblemKind) {
        self.problems.push(Problem {
            item: item.into(),
            kind,
        });
    }

    fn read(&mut self, table: Table) {
        for (name, value) in table {
            match name.as_str() {
                "dictionaries" => self.dictionaries(value),
                "mode_indicator" => match value.as_bool() {
                    Some(show) => self.settings.config.mode_indicator = show,
                    None => self.problem(name, ProblemKind::NotABool),
                },
                "marks" => self.section(&name, value, Self::mark),
                "romaji" => self.section(&name, value, Self::romaji),
                "keys" => self.section(&name, value, Self::keys),
                "control" => self.section(&name, value, Self::control),
                "ranking" => self.section(&name, value, Self::ranking),
                "functions" => self.section(&name, value, Self::functions),
                "files" => self.files(value),
                _ => self.problem(name, ProblemKind::UnknownItem),
            }
        }
    }

    fn section(&mut self, name: &str, value: Value, item: fn(&mut Self, &str, &str, Value)) {
        match value {
            Value::Table(table) => {
                for (key, value) in table {
                    item(self, &format!("{name}.{key}"), &key, value);
                }
            }
            _ => self.problem(name, ProblemKind::NotATable),
        }
    }

    fn strings(&mut self, item: &str, value: Value) -> Option<Vec<String>> {
        let strings = match value {
            Value::Array(values) => values
                .into_iter()
                .map(|v| v.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>(),
            _ => None,
        };
        if strings.is_none() {
            self.problem(item, ProblemKind::NotStrings);
        }
        strings
    }

    fn dictionaries(&mut self, value: Value) {
        let Some(names) = self.strings("dictionaries", value) else {
            return;
        };
        let file = |name: &&String| !name.starts_with(BUILTIN_PREFIX);
        if let Some(outside) = names.iter().filter(file).find(|n| !stays_inside(n)) {
            return self.problem("dictionaries", ProblemKind::OutsideFolder(outside.clone()));
        }
        let mut sources = Vec::new();
        for name in &names {
            sources.push(match name.strip_prefix(BUILTIN_PREFIX) {
                Some(builtin) if builtin_dictionary(builtin).is_some() => {
                    DictionarySource::Builtin(builtin.to_owned())
                }
                Some(builtin) => {
                    let unknown = ProblemKind::UnknownBuiltinDictionary(builtin.to_owned());
                    self.problem("dictionaries", unknown);
                    continue;
                }
                None if name == USER_CUSTOM => DictionarySource::UserCustom,
                None => DictionarySource::File(self.dir.join(DICTIONARY_DIR).join(name)),
            });
        }
        if !sources.contains(&DictionarySource::UserCustom) {
            sources.insert(0, DictionarySource::UserCustom);
        }
        self.settings.dictionaries = Some(sources);
    }

    fn control(&mut self, item: &str, key: &str, value: Value) {
        if key != "port" {
            return self.problem(item, ProblemKind::UnknownItem);
        }
        match value.as_integer().and_then(|port| u16::try_from(port).ok()) {
            Some(port) if port > 0 => self.settings.control_port = Some(port),
            _ => self.problem(item, ProblemKind::NotAPort),
        }
    }

    fn ranking(&mut self, item: &str, key: &str, value: Value) {
        let number = || {
            value
                .as_float()
                .or_else(|| value.as_integer().map(|n| n as f64))
                .map(|n| n as f32)
                .filter(|n| n.is_finite())
        };
        match key {
            "model" => match value.as_bool() {
                Some(model) => self.settings.ranking_model = model,
                None => self.problem(item, ProblemKind::NotABool),
            },
            "history_scale" => match number().filter(|n| (0.0..=1.0).contains(n)) {
                Some(scale) => self.settings.history_scale = Some(scale),
                None => self.problem(item, ProblemKind::NotAShare),
            },
            "context_strength" => match number().filter(|n| *n >= 0.0) {
                Some(strength) => self.settings.context_strength = strength,
                None => self.problem(item, ProblemKind::NotAFactor),
            },
            _ => self.problem(item, ProblemKind::UnknownItem),
        }
    }

    fn functions(&mut self, item: &str, key: &str, value: Value) {
        if key != "disabled" {
            return self.problem(item, ProblemKind::UnknownItem);
        }
        if let Some(names) = self.strings(item, value) {
            self.settings.disabled_functions = names;
        }
    }

    /// The shared table, then the running OS's table over it. Every OS's
    /// table is checked, though only the running one's paths are resolved.
    fn files(&mut self, value: Value) {
        let Value::Table(table) = value else {
            return self.problem("files", ProblemKind::NotATable);
        };
        let mut running = Vec::new();
        let mut selections_item = None;
        for (key, value) in table {
            let item = format!("files.{key}");
            let Value::Table(entries) = value else {
                if let Some(path) = self.file(&item, &key, &value) {
                    self.put_file(&key, path);
                    if key == "selections" {
                        selections_item = Some(item);
                    }
                }
                continue;
            };
            let Some(os) = Os::ALL.into_iter().find(|os| os_table(*os) == key) else {
                self.problem(item, ProblemKind::UnknownItem);
                continue;
            };
            for (key, value) in entries {
                let item = format!("{item}.{key}");
                if let Some(path) = self.file(&item, &key, &value)
                    && Os::RUNNING == Some(os)
                {
                    running.push((item, key, path));
                }
            }
        }
        for (item, key, path) in running {
            self.put_file(&key, path);
            if key == "selections" {
                selections_item = Some(item);
            }
        }
        // Neither can be at the other's default, so only both moved meet.
        let files = &self.settings.files;
        if place(&files.custom) == place(&files.selections)
            && let Some(item) = selections_item
        {
            self.settings.files.selections = Files::in_folder(self.dir).selections;
            self.problem(item, ProblemKind::KeptForElse);
        }
    }

    /// The file `value` names as `key`, or `None` after telling why not.
    fn file(&mut self, item: &str, key: &str, value: &Value) -> Option<PathBuf> {
        if !matches!(key, "custom" | "selections") {
            self.problem(item, ProblemKind::UnknownItem);
            return None;
        }
        let Some(written) = value.as_str() else {
            self.problem(item, ProblemKind::NotAString);
            return None;
        };
        let Some(path) = file_path(written, self.dir) else {
            self.problem(item, ProblemKind::NotAFile);
            return None;
        };
        let defaults = Files::in_folder(self.dir);
        let own = match key {
            "custom" => &defaults.custom,
            _ => &defaults.selections,
        };
        if kept_for_else(&path, self.dir, own) {
            self.problem(item, ProblemKind::KeptForElse);
            return None;
        }
        Some(path)
    }

    fn put_file(&mut self, key: &str, path: PathBuf) {
        match key {
            "custom" => self.settings.files.custom = path,
            _ => self.settings.files.selections = path,
        }
    }

    fn mark(&mut self, item: &str, key: &str, value: Value) {
        let mark = match value.as_str() {
            Some(s) if (key == "hold" || !s.is_empty()) && !s.contains(['\t', '\n', '\r']) => {
                s.to_owned()
            }
            _ => return self.problem(item, ProblemKind::BadMark),
        };
        let marks = &mut self.settings.config.marks;
        let field = match key {
            "reading" => &mut marks.reading,
            "candidate" => &mut marks.candidate,
            "okurigana" => &mut marks.okurigana,
            "registration" => &mut marks.registration,
            "cursor" => &mut marks.cursor,
            "hold" => &mut marks.hold,
            _ => return self.problem(item, ProblemKind::UnknownItem),
        };
        *field = mark;
    }

    fn romaji(&mut self, item: &str, key: &str, value: Value) {
        if key == "keep_unfinished" {
            return match value.as_bool() {
                Some(keep) => self.settings.config.keep_unfinished_romaji = keep,
                None => self.problem(item, ProblemKind::NotABool),
            };
        }
        if key != "tables" {
            return self.problem(item, ProblemKind::UnknownItem);
        }
        let Some(names) = self.strings(item, value) else {
            return;
        };
        if let Some(outside) = names.iter().find(|n| !stays_inside(n)) {
            return self.problem(item, ProblemKind::OutsideFolder(outside.clone()));
        }
        let mut table = RomajiTable::empty();
        self.settings.romaji_tables = Some(names.clone());
        for name in names {
            let text = match read_romaji_table(self.dir, &name) {
                Ok(text) => text,
                Err(error) => {
                    self.problem(
                        item,
                        ProblemKind::RomajiUnreadable {
                            table: name,
                            error: error.to_string(),
                        },
                    );
                    continue;
                }
            };
            let invalid = table.apply(&text);
            if !invalid.is_empty() {
                self.problem(
                    item,
                    ProblemKind::RomajiInvalidLines {
                        table: name,
                        lines: invalid,
                    },
                );
            }
        }
        self.settings.config.romaji = table;
    }

    fn keys(&mut self, item: &str, key: &str, value: Value) {
        if key == "pass_while_composing" {
            let Some(names) = self.strings(item, value) else {
                return;
            };
            let mut pass = Modifiers::default();
            for name in names {
                match name.as_str() {
                    "cmd" => pass.cmd = true,
                    "ctrl" => pass.ctrl = true,
                    "alt" => pass.alt = true,
                    _ => return self.problem(item, ProblemKind::UnknownModifier(name)),
                }
            }
            self.settings.config.pass_while_composing = pass;
            return;
        }
        if key == "send_except" {
            if let Some(apps) = self.strings(item, value) {
                self.settings.config.send_except = apps;
            }
            return;
        }
        if key == "tap_timeout_ms" {
            match value.as_integer().and_then(|ms| u64::try_from(ms).ok()) {
                Some(ms) if ms > 0 => self.settings.config.tap_timeout_ms = ms,
                _ => self.problem(item, ProblemKind::NotAPositiveInteger),
            }
            return;
        }
        if key == "abc_on_capital" {
            return match value.as_bool() {
                Some(switch) => self.settings.config.abc_on_capital = switch,
                None => self.problem(item, ProblemKind::NotABool),
            };
        }
        let Value::Table(table) = value else {
            return self.problem(item, ProblemKind::NotATable);
        };
        if key == APPLICATION_TABLE {
            return self.application(item, table);
        }
        if key == REGISTRATION_TABLE {
            return self.registration(item, table);
        }
        // A mode table is read inside the registration table only, so that
        // the tables kept as written hold every line that binds a key.
        let Some(scene) = Scene::named(key).filter(|s| !matches!(s, Scene::Registration(_))) else {
            return self.problem(item, ProblemKind::UnknownItem);
        };
        for (written, to) in table {
            let at = format!("{item}.{written}");
            if let Some(line) = self.binding(&at, scene, written, &to) {
                bind(&mut self.settings.config.bindings, scene, line);
            }
        }
    }

    /// Every table kept as written, and the registration table's bindings
    /// in both modes, then each mode's table over them in that mode, whatever
    /// order the file writes them in.
    fn registration(&mut self, item: &str, table: Table) {
        let mut tables = RegistrationTables::default();
        for (written, to) in table {
            let at = format!("{item}.{written}");
            let Value::Table(table) = to else {
                let shared = Scene::Registration(None);
                if let Some(line) = self.binding(&at, shared, written, &to) {
                    write_binding(&mut tables.shared, line);
                }
                continue;
            };
            let Some(mode) = MODES.into_iter().find(|mode| mode_table(*mode) == written) else {
                self.problem(at, ProblemKind::UnknownItem);
                continue;
            };
            let lines = tables.modes.entry(mode).or_default();
            for (written, to) in table {
                let at = format!("{at}.{written}");
                if let Some(line) = self.binding(&at, Scene::Registration(Some(mode)), written, &to)
                {
                    write_binding(lines, line);
                }
            }
        }
        tables.modes.retain(|_, lines| !lines.is_empty());
        let bindings = &mut self.settings.config.bindings;
        for &line in &tables.shared {
            bind(bindings, Scene::Registration(None), line);
        }
        for (&mode, lines) in &tables.modes {
            for &line in lines {
                bind(bindings, Scene::Registration(Some(mode)), line);
            }
        }
        self.settings.registration_tables = tables;
    }

    /// The key a line of `scene`'s table binds, pressed so, and its action,
    /// `None` to take the binding out; reported at `at` when it cannot be
    /// read.
    fn binding(
        &mut self,
        at: &str,
        scene: Scene,
        written: String,
        to: &Value,
    ) -> Option<BindingLine> {
        let Some(to) = to.as_str() else {
            self.problem(at, ProblemKind::NotAString);
            return None;
        };
        let Some((from, gesture)) = parse_binding_key(&written) else {
            self.problem(at, ProblemKind::UnknownKey(written));
            return None;
        };
        let to = match to {
            UNBOUND => None,
            to => match parse_action(to) {
                Some(action) if scene.allows(action) => Some(action),
                Some(_) => {
                    self.problem(at, ProblemKind::ActionNotHere(to.to_owned()));
                    return None;
                }
                None => {
                    self.problem(at, ProblemKind::UnknownAction(to.to_owned()));
                    return None;
                }
            },
        };
        // The host pastes once the key is handled, after what a held key
        // types, not before it as a held key's action goes.
        if to == Some(Action::Paste) && gesture == Gesture::Hold {
            self.problem(at, ProblemKind::ActionNotHeld(format_action(Action::Paste)));
            return None;
        }
        if to == Some(Action::Paste) && Some(from) == pasted_by_application(Os::RUNNING) {
            self.problem(at, ProblemKind::PastedByApplication);
        }
        Some((from, gesture, to))
    }

    /// Every table kept as written, and the shared remaps, then those of the
    /// running OS's table over them, sent whatever order the file writes
    /// them in.
    fn application(&mut self, item: &str, table: Table) {
        let mut tables = ApplicationTables::default();
        for (written, to) in table {
            let at = format!("{item}.{written}");
            match to {
                Value::String(to) => {
                    if let Some((from, to)) = self.remap(&at, &written, &to) {
                        write(&mut tables.shared, from, to);
                    }
                }
                Value::Table(table) => {
                    let Some(os) = Os::ALL.into_iter().find(|os| os_table(*os) == written) else {
                        self.problem(at, ProblemKind::UnknownItem);
                        continue;
                    };
                    let entries = tables.os.entry(os).or_default();
                    for (written, to) in table {
                        let at = format!("{at}.{written}");
                        let Some(to) = to.as_str() else {
                            self.problem(at, ProblemKind::NotAString);
                            continue;
                        };
                        if let Some((from, to)) = self.remap(&at, &written, to) {
                            write(entries, from, to);
                        }
                    }
                }
                _ => self.problem(at, ProblemKind::NotAString),
            }
        }
        tables.os.retain(|_, entries| !entries.is_empty());
        let running = Os::RUNNING.and_then(|os| tables.os.get(&os));
        let remaps = &mut self.settings.config.bindings.application;
        for &(from, to) in tables.shared.iter().chain(running.into_iter().flatten()) {
            remaps.retain(|r| r.from != from);
            if let Some(to) = to {
                remaps.push(Remap { from, to });
            }
        }
        self.settings.application_tables = tables;
    }

    /// The key pressed and the key sent in its place, `None` to take a remap
    /// out; reported at `at` when either cannot be.
    fn remap(&mut self, at: &str, written: &str, to: &str) -> Option<(Chord, Option<Chord>)> {
        let Some(from) = parse_chord(written) else {
            self.problem(at, ProblemKind::UnknownKey(written.to_owned()));
            return None;
        };
        if is_modifier(from.key) {
            self.problem(at, ProblemKind::ModifierKey);
            return None;
        }
        let to = match to {
            UNBOUND => None,
            to => match parse_chord(to) {
                Some(to) if sendable(to.key) => Some(to),
                Some(_) => {
                    self.problem(at, ProblemKind::NotSendable);
                    return None;
                }
                None => {
                    self.problem(at, ProblemKind::UnknownKey(to.to_owned()));
                    return None;
                }
            },
        };
        Some((from, to))
    }
}

/// Writes `from` into a table as `to`, in place of a line for the same key
/// written another way before it.
fn write(entries: &mut Vec<(Chord, Option<Chord>)>, from: Chord, to: Option<Chord>) {
    entries.retain(|(f, _)| *f != from);
    entries.push((from, to));
}

/// Writes a binding into a table, in place of a line for the same key,
/// pressed so, written another way before it.
fn write_binding(lines: &mut Vec<BindingLine>, line: BindingLine) {
    lines.retain(|(from, gesture, _)| (*from, *gesture) != (line.0, line.1));
    lines.push(line);
}

/// Binds a key in `scene` as a line of its table says.
fn bind(bindings: &mut Bindings, scene: Scene, (from, gesture, to): BindingLine) {
    for bindings in scene.bindings_mut(bindings) {
        bindings.retain(|b| (b.from, b.gesture) != (from, gesture));
        if let Some(to) = to {
            bindings.push(Binding { from, gesture, to });
        }
    }
}
