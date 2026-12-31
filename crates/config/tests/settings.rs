use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use proptest::collection::{btree_map, vec};
use proptest::prelude::*;

use kanaemi_config::{
    APPLICATION_TABLE, ApplicationTables, DictionarySource, FILE_NAME, Files, ProblemKind,
    RegistrationTables, SELECTIONS_FILE, Settings, TEMPLATE, UNBOUND, USER_CUSTOM_FILE, actions,
    binding_tables, bindings_table, default_romaji_table, format_action, key_names, mode_table,
    os_table, parse_action, parse_binding_key, parse_chord, read_or_create, read_romaji_table,
    sendable_keys,
};
use kanaemi_core::{
    Action, Binding, Chord, Config, Gesture, Key, Mode, Modifiers, Os, Remap, RomajiTable,
};

fn load(text: &str) -> (Settings, Vec<String>) {
    load_in(text, Path::new("/nonexistent"))
}

fn load_in(text: &str, dir: &Path) -> (Settings, Vec<String>) {
    let (settings, problems) = Settings::load(text, dir);
    (settings, problems.into_iter().map(|p| p.item).collect())
}

/// The configuration read from a file that writes nothing.
fn defaults() -> Config {
    Config {
        romaji: default_romaji_table(),
        ..Config::default()
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("kanaemi-config-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn ctrl(c: char) -> Chord {
    Chord {
        key: Key::Char(c),
        mods: Modifiers {
            ctrl: true,
            ..Default::default()
        },
    }
}

fn cmd(c: char) -> Chord {
    Chord {
        key: Key::Char(c),
        mods: Modifiers {
            cmd: true,
            ..Default::default()
        },
    }
}

fn plain(key: Key) -> Chord {
    Chord {
        key,
        mods: Modifiers::default(),
    }
}

fn target(bindings: &[Binding], from: Chord) -> Option<Action> {
    bindings
        .iter()
        .find(|b| b.from == from && b.gesture == Gesture::Press)
        .map(|b| b.to)
}

fn tapped(bindings: &[Binding], key: Key) -> Option<Action> {
    bindings
        .iter()
        .find(|b| b.from == plain(key) && b.gesture == Gesture::Tap)
        .map(|b| b.to)
}

fn sent(remaps: &[Remap], from: Chord) -> Option<Chord> {
    remaps.iter().find(|b| b.from == from).map(|b| b.to)
}

#[test]
fn an_empty_file_gives_the_defaults() {
    let (settings, problems) = load("");
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(settings.config, defaults());
    assert_eq!(settings.dictionaries, None);
    assert_eq!(settings.romaji_tables, None);
}

#[test]
fn marks_can_be_changed_one_by_one() {
    let (settings, problems) = load("[marks]\nreading = \"▽\"\ncursor = \"_\"");
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(settings.config.marks.reading, "▽");
    assert_eq!(settings.config.marks.cursor, "_");
    assert_eq!(
        settings.config.marks.candidate,
        Config::default().marks.candidate
    );
}

#[test]
fn the_mark_of_a_held_key_can_be_changed() {
    let (settings, problems) = load("[marks]\nhold = \"▼\"");
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(settings.config.marks.hold, "▼");
}

#[test]
fn the_mark_of_a_held_key_can_be_empty() {
    let (settings, problems) = load("[marks]\nhold = \"\"");
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(settings.config.marks.hold, "");
}

#[test]
fn a_mark_must_be_a_non_empty_line() {
    let (settings, problems) = load("[marks]\nreading = \"\"\ncandidate = \"a\\tb\"");
    assert_eq!(problems, ["marks.reading", "marks.candidate"]);
    assert_eq!(settings.config.marks, Config::default().marks);
}

#[test]
fn the_mode_indicator_can_be_turned_off() {
    let (settings, problems) = load("mode_indicator = false");
    assert_eq!(problems, Vec::<String>::new());
    assert!(!settings.config.mode_indicator);
    let (settings, problems) = load("mode_indicator = \"no\"");
    assert_eq!(problems, ["mode_indicator"]);
    assert!(settings.config.mode_indicator);
}

#[test]
fn the_ranking_model_is_used_unless_turned_off() {
    let (settings, problems) = load("");
    assert_eq!(problems, Vec::<String>::new());
    assert!(settings.ranking_model);
    let (settings, problems) = load("[ranking]\nmodel = false");
    assert_eq!(problems, Vec::<String>::new());
    assert!(!settings.ranking_model);
    let (settings, problems) = load("[ranking]\nmodel = \"no\"\nunknown = 1");
    assert_eq!(problems, ["ranking.model", "ranking.unknown"]);
    assert!(settings.ranking_model);
}

#[test]
fn the_history_scale_and_the_context_strength_are_read_within_their_ranges() {
    let (settings, _) = load("");
    assert_eq!(settings.history_scale, None);
    assert_eq!(settings.context_strength, 1.0);
    let (settings, problems) = load("[ranking]\nhistory_scale = 0.25\ncontext_strength = 2.5");
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(settings.history_scale, Some(0.25));
    assert_eq!(settings.context_strength, 2.5);
    let (settings, problems) = load("[ranking]\nhistory_scale = 0\ncontext_strength = 3");
    assert_eq!(problems, Vec::<String>::new(), "whole numbers are numbers");
    assert_eq!(settings.history_scale, Some(0.0));
    assert_eq!(settings.context_strength, 3.0);
    for text in [
        "history_scale = 1.5",
        "history_scale = -0.1",
        "history_scale = nan",
        "history_scale = \"half\"",
        "context_strength = -1",
        "context_strength = inf",
        "context_strength = 1e100",
        "context_strength = true",
    ] {
        let (settings, problems) = load(&format!("[ranking]\n{text}"));
        let item = format!("ranking.{}", text.split_once(' ').unwrap().0);
        assert_eq!(problems, [item], "{text}");
        assert_eq!(settings.history_scale, None, "{text}");
        assert_eq!(settings.context_strength, 1.0, "{text}");
    }
    let (_, problems) = load("[ranking]\nhistory_scale = 2\ncontext_strength = 2");
    assert_eq!(problems, ["ranking.history_scale"], "each item on its own");
}

#[test]
fn the_model_is_toggled_only_while_choosing_a_candidate() {
    let (settings, problems) = load("[keys.candidates]\n\"f12\" = \"@toggle-model\"");
    assert_eq!(problems, Vec::<String>::new());
    let f12 = Chord {
        key: Key::F(12),
        mods: Modifiers::default(),
    };
    assert_eq!(
        target(&settings.config.bindings.candidates, f12),
        Some(Action::ToggleModel)
    );
    for scene in ["reading", "completion", "kana", "registration"] {
        let (_, problems) = load(&format!("[keys.{scene}]\n\"f12\" = \"@toggle-model\""));
        assert_eq!(problems, [format!("keys.{scene}.f12")], "{scene}");
    }
}

#[test]
fn unfinished_romaji_is_kept_unless_turned_off() {
    let (settings, problems) = load("");
    assert_eq!(problems, Vec::<String>::new());
    assert!(settings.config.keep_unfinished_romaji);
    let (settings, problems) = load("[romaji]\nkeep_unfinished = false");
    assert_eq!(problems, Vec::<String>::new());
    assert!(!settings.config.keep_unfinished_romaji);
    let (settings, problems) = load("[romaji]\nkeep_unfinished = \"no\"");
    assert_eq!(problems, ["romaji.keep_unfinished"]);
    assert!(settings.config.keep_unfinished_romaji);
}

#[test]
fn a_control_port_is_read_from_the_control_table() {
    let (settings, problems) = load("[control]\nport = 50123");
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(settings.control_port, Some(50123));
}

#[test]
fn without_a_control_port_nothing_listens() {
    assert_eq!(load("").0.control_port, None);
    assert_eq!(load(TEMPLATE).0.control_port, None);
}

#[test]
fn a_control_port_is_a_port_number() {
    for value in ["0", "65536", "-1", "\"50123\"", "1.5"] {
        let (settings, problems) = load(&format!("[control]\nport = {value}"));
        assert_eq!(problems, ["control.port"], "{value}");
        assert_eq!(settings.control_port, None, "{value}");
    }
}

fn home() -> PathBuf {
    let variable = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    PathBuf::from(std::env::var_os(variable).expect("the home folder is known"))
}

#[test]
fn the_files_with_typed_words_are_in_the_settings_folder_unless_written() {
    let dir = Path::new("base");
    let (settings, problems) = load_in("", dir);
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(settings.files, Files::in_folder(dir));
    assert_eq!(settings.files.custom, dir.join(USER_CUSTOM_FILE));
    assert_eq!(settings.files.selections, dir.join(SELECTIONS_FILE));
}

#[test]
fn a_file_with_typed_words_is_named_by_an_absolute_path_or_one_from_the_settings_folder() {
    let dir = Path::new("base");
    let sync = std::env::temp_dir().join("sync").join("custom.tsv");
    let text = format!("[files]\ncustom = {sync:?}\nselections = \"private/selections.tsv\"");
    let (settings, problems) = load_in(&text, dir);
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(settings.files.custom, sync);
    assert_eq!(
        settings.files.selections,
        dir.join("private/selections.tsv")
    );
}

#[test]
fn a_leading_tilde_names_the_home_folder() {
    let dir = Path::new("base");
    let text = "[files]\ncustom = \"~/sync/custom.tsv\"\nselections = \"~other/selections.tsv\"";
    let (settings, problems) = load_in(text, dir);
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(settings.files.custom, home().join("sync/custom.tsv"));
    assert_eq!(settings.files.selections, dir.join("~other/selections.tsv"));
}

#[test]
fn a_file_with_typed_words_that_cannot_be_read_stays_in_the_settings_folder() {
    let dir = Path::new("base");
    let text = "[files]\ncustom = 1\nselections = \"\"\nunknown = \"a.tsv\"";
    let (settings, problems) = load_in(text, dir);
    assert_eq!(
        problems,
        ["files.custom", "files.selections", "files.unknown"]
    );
    assert_eq!(settings.files, Files::in_folder(dir));
    let (settings, problems) = load_in("files = \"/sync\"", dir);
    assert_eq!(problems, ["files"]);
    assert_eq!(settings.files, Files::in_folder(dir));
}

#[test]
fn the_table_of_the_running_os_puts_a_file_with_typed_words_over_the_shared_one() {
    let dir = Path::new("base");
    let text = "[files.macos]\ncustom = \"macos.tsv\"\n\
        [files.windows]\ncustom = \"windows.tsv\"\n\
        [files.linux]\ncustom = \"linux.tsv\"\n\
        [files]\ncustom = \"shared.tsv\"\nselections = \"picks.tsv\"\n";
    let (settings, problems) = load_in(text, dir);
    assert_eq!(problems, Vec::<String>::new());
    let custom = match Os::RUNNING {
        Some(Os::MacOs) => "macos.tsv",
        Some(Os::Windows) => "windows.tsv",
        Some(Os::Linux) => "linux.tsv",
        None => "shared.tsv",
    };
    assert_eq!(settings.files.custom, dir.join(custom));
    assert_eq!(settings.files.selections, dir.join("picks.tsv"));
}

#[test]
fn every_os_table_of_the_files_with_typed_words_is_checked() {
    let dir = Path::new("base");
    let text = "[files.windows]\ncustom = 1\nunknown = \"a.tsv\"\n\
        [files.macos]\nselections = \"\"\n\
        [files.bsd]\ncustom = \"a.tsv\"\n";
    let (settings, problems) = load_in(text, dir);
    assert_eq!(
        problems,
        [
            "files.windows.custom",
            "files.windows.unknown",
            "files.macos.selections",
            "files.bsd"
        ]
    );
    assert_eq!(settings.files, Files::in_folder(dir));
}

#[test]
fn a_file_with_typed_words_cannot_be_put_where_the_settings_folder_keeps_something_else() {
    let dir = Path::new("base");
    for (key, written) in [
        ("custom", "selections.tsv"),
        ("selections", "custom.tsv"),
        ("selections", "./custom.tsv"),
        ("custom", "config.toml"),
        ("custom", "ranking.model"),
        ("custom", "dictionaries/custom.tsv"),
        ("custom", "sub/../dictionaries/custom.tsv"),
        ("selections", "romaji/picks.tsv"),
        ("selections", "functions/picks.tsv"),
        ("selections", "custom.tsv.lock"),
        ("custom", "sync/words.lock"),
    ] {
        let (settings, problems) = load_in(&format!("[files]\n{key} = {written:?}"), dir);
        assert_eq!(problems, [format!("files.{key}")], "{key} = {written}");
        assert_eq!(settings.files, Files::in_folder(dir), "{key} = {written}");
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn a_place_kept_for_something_else_is_found_whatever_its_case_where_files_are_found_so() {
    let dir = Path::new("base");
    for (key, written) in [
        ("selections", "CUSTOM.TSV"),
        ("custom", "Config.toml"),
        ("custom", "Dictionaries/private.tsv"),
    ] {
        let (_, problems) = load_in(&format!("[files]\n{key} = {written:?}"), dir);
        assert_eq!(problems, [format!("files.{key}")], "{key} = {written}");
    }
    let text = "[files]\ncustom = \"words.tsv\"\nselections = \"WORDS.tsv\"";
    assert_eq!(load_in(text, dir).1, ["files.selections"]);
}

#[test]
fn the_files_with_typed_words_cannot_be_one_file() {
    let dir = Path::new("base");
    let text = "[files]\ncustom = \"words.tsv\"\nselections = \"words.tsv\"";
    let (settings, problems) = load_in(text, dir);
    assert_eq!(problems, ["files.selections"]);
    assert_eq!(settings.files.custom, dir.join("words.tsv"));
    assert_eq!(settings.files.selections, dir.join(SELECTIONS_FILE));
}

#[test]
fn the_template_names_the_files_with_typed_words_where_they_are_by_default() {
    let dir = Path::new("base");
    assert_eq!(
        load_in(&uncommented_template(), dir).0.files,
        Files::in_folder(dir)
    );
}

#[test]
fn an_unknown_control_item_is_reported() {
    let (_, problems) = load("[control]\nhost = \"localhost\"");
    assert_eq!(problems, ["control.host"]);
}

#[test]
fn functions_are_on_until_listed_as_disabled() {
    assert_eq!(load("").0.disabled_functions, Vec::<String>::new());
    assert_eq!(
        load(&uncommented_template()).0.disabled_functions,
        Vec::<String>::new()
    );
    let (settings, problems) = load("[functions]\ndisabled = [\"dai\", \"builtin:uuid\"]");
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(settings.disabled_functions, ["dai", "builtin:uuid"]);
}

#[test]
fn disabled_functions_are_a_list_of_names() {
    let (settings, problems) = load("[functions]\ndisabled = \"dai\"\nenabled = []");
    assert_eq!(problems, ["functions.disabled", "functions.enabled"]);
    assert_eq!(settings.disabled_functions, Vec::<String>::new());
}

#[test]
fn romaji_tables_stack_bundled_tables_and_files() {
    let dir = temp_dir("romaji");
    fs::create_dir_all(dir.join("romaji")).unwrap();
    fs::write(dir.join("romaji").join("mine.tsv"), "qq\tくく\n").unwrap();
    let (settings, problems) = load_in("[romaji]\ntables = [\"hepburn\", \"mine.tsv\"]", &dir);
    assert_eq!(problems, Vec::<String>::new());
    let mut expected = RomajiTable::empty();
    expected.apply(read_romaji_table(&dir, "hepburn").unwrap());
    expected.apply("qq\tくく\n");
    assert_eq!(settings.config.romaji, expected);
    assert_eq!(
        settings.romaji_tables.as_deref(),
        Some(&["hepburn".to_owned(), "mine.tsv".to_owned()][..])
    );
}

#[test]
fn an_unknown_or_unreadable_romaji_table_is_skipped() {
    let (settings, problems) = load("[romaji]\ntables = [\"hepburn\", \"nowhere.tsv\"]");
    assert_eq!(problems, ["romaji.tables"]);
    assert_ne!(settings.config.romaji, RomajiTable::empty());
}

#[test]
fn bindings_are_changed_added_and_removed() {
    let (settings, problems) = load(
        "[keys.reading]\n\"ctrl+r\" = \"@register\"\n\"ctrl+n\" = \"@none\"\n\"ctrl+h\" = \"@delete\"\n\"space\" = \"@commit\"",
    );
    assert_eq!(problems, Vec::<String>::new());
    let reading = &settings.config.bindings.reading;
    assert_eq!(target(reading, ctrl('r')), Some(Action::Register));
    assert_eq!(target(reading, ctrl('n')), None);
    assert_eq!(target(reading, ctrl('h')), Some(Action::Delete));
    assert_eq!(target(reading, plain(Key::Space)), Some(Action::Commit));
    assert_eq!(
        settings.config.bindings.candidates,
        Config::default().bindings.candidates
    );
}

#[test]
fn a_binding_that_cannot_be_read_is_skipped() {
    let (_, problems) = load("[keys.reading]\n\"ctrl+\" = \"@commit\"\n\"ctrl+x\" = \"@jump\"");
    assert_eq!(problems, ["keys.reading.ctrl+", "keys.reading.ctrl+x"]);
}

#[test]
fn modifiers_that_commit_and_pass_while_composing() {
    let (settings, problems) = load("[keys]\npass_while_composing = [\"cmd\", \"alt\"]");
    assert_eq!(problems, Vec::<String>::new());
    let pass = settings.config.pass_while_composing;
    assert_eq!((pass.cmd, pass.ctrl, pass.alt), (true, false, true));
}

#[test]
fn applications_the_keys_are_not_sent_in_replace_the_shipped_ones() {
    let (settings, problems) = load("[keys]\nsend_except = [\"com.example.Terminal\"]");
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(settings.config.send_except, ["com.example.Terminal"]);
    let (settings, problems) = load("[keys]\nsend_except = [1]");
    assert_eq!(problems, ["keys.send_except"]);
    assert_eq!(settings.config.send_except, defaults().send_except);
}

#[test]
fn dictionaries_are_listed_in_order() {
    let dir = Path::new("/base");
    let (settings, problems) = load_in("dictionaries = [\"a.tsv\", \"custom\", \"b.tsv\"]", dir);
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(
        settings.dictionaries,
        Some(vec![
            DictionarySource::File(dir.join("dictionaries").join("a.tsv")),
            DictionarySource::UserCustom,
            DictionarySource::File(dir.join("dictionaries").join("b.tsv")),
        ])
    );
}

#[test]
fn a_built_in_dictionary_is_listed_by_its_name() {
    let (settings, problems) = load("dictionaries = [\"custom\", \"builtin:date\"]");
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(
        settings.dictionaries,
        Some(vec![
            DictionarySource::UserCustom,
            DictionarySource::Builtin("date".to_owned()),
        ])
    );
}

#[test]
fn an_unknown_built_in_dictionary_is_reported_and_left_out() {
    let (settings, problems) = load("dictionaries = [\"custom\", \"builtin:nothing\"]");
    assert_eq!(problems, ["dictionaries"]);
    assert_eq!(
        settings.dictionaries,
        Some(vec![DictionarySource::UserCustom])
    );
}

#[test]
fn the_user_custom_dictionary_goes_first_when_not_listed() {
    let (settings, _) = load("dictionaries = [\"a.tsv\"]");
    assert_eq!(
        settings.dictionaries.unwrap()[0],
        DictionarySource::UserCustom
    );
}

#[test]
fn a_file_that_is_not_toml_gives_the_defaults() {
    let (settings, problems) = load("[marks\nreading = 1");
    assert_eq!(problems, ["config.toml"]);
    assert_eq!(settings.config, defaults());
}

#[test]
fn unknown_items_are_reported() {
    let (_, problems) = load("colour = \"red\"\n[marks]\nshape = \"x\"");
    assert_eq!(problems, ["colour", "marks.shape"]);
}

#[test]
fn chords() {
    assert_eq!(parse_chord("ctrl+h"), Some(ctrl('h')));
    assert_eq!(
        parse_chord("shift+space"),
        Some(Chord {
            key: Key::Space,
            mods: Modifiers {
                shift: true,
                ..Default::default()
            }
        })
    );
    assert_eq!(parse_chord("f12"), Some(plain(Key::F(12))));
    assert_eq!(parse_chord(";"), Some(plain(Key::Char(';'))));
    assert_eq!(parse_chord("ctrl+"), None);
    assert_eq!(parse_chord("hyper+a"), None);
    assert_eq!(parse_chord("ab"), None);
    assert_eq!(parse_chord("page-down"), Some(plain(Key::PageDown)));
    assert_eq!(parse_chord("page-up"), Some(plain(Key::PageUp)));
}

#[test]
fn ctrl_n_and_ctrl_p_turn_the_page_of_a_list_shown_and_convert_nothing() {
    let (settings, problems) = load("");
    assert_eq!(problems, Vec::<String>::new());
    let bindings = &settings.config.bindings;
    for list in [&bindings.candidates, &bindings.completion] {
        assert_eq!(target(list, ctrl('n')), Some(Action::NextPage));
        assert_eq!(target(list, ctrl('p')), Some(Action::PreviousPage));
    }
    assert_eq!(target(&bindings.reading, ctrl('n')), None);
    assert_eq!(target(&bindings.reading, ctrl('p')), None);
}

#[test]
fn ctrl_r_toggles_the_model_while_choosing_and_nowhere_else() {
    let (settings, problems) = load("");
    assert_eq!(problems, Vec::<String>::new());
    let bindings = &settings.config.bindings;
    assert_eq!(
        target(&bindings.candidates, ctrl('r')),
        Some(Action::ToggleModel)
    );
    assert_eq!(target(&bindings.completion, ctrl('r')), None);
    assert_eq!(target(&bindings.reading, ctrl('r')), None);
}

#[test]
fn page_keys_are_bound_where_a_list_is_shown_and_nowhere_else() {
    assert_eq!(parse_action("@next-page"), Some(Action::NextPage));
    assert_eq!(parse_action("@previous-page"), Some(Action::PreviousPage));
    assert_eq!(parse_action("@paste"), Some(Action::Paste));
    let (settings, problems) = load(
        "[keys.candidates]\n\"page-down\" = \"@next-page\"\n\
         [keys.completion]\n\"page-up\" = \"@previous-page\"",
    );
    assert_eq!(problems, Vec::<String>::new());
    let bindings = &settings.config.bindings;
    assert_eq!(
        target(&bindings.candidates, plain(Key::PageDown)),
        Some(Action::NextPage)
    );
    assert_eq!(
        target(&bindings.completion, plain(Key::PageUp)),
        Some(Action::PreviousPage)
    );
    for table in ["reading", "registration", "kana", "abc"] {
        assert!(!actions(table).contains(&Action::NextPage), "{table}");
        assert!(!actions(table).contains(&Action::PreviousPage), "{table}");
    }
}

/// The template with every setting line uncommented.
fn uncommented_template() -> String {
    kanaemi_config::TEMPLATE
        .lines()
        .map(|line| match line.strip_prefix('#') {
            Some(rest) if !rest.starts_with([' ', '#']) && !rest.is_empty() => rest,
            _ => line,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn the_template_changes_nothing_as_it_is() {
    let (settings, problems) = load(kanaemi_config::TEMPLATE);
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(settings.config, defaults());
}

#[test]
fn the_template_states_the_defaults() {
    let (settings, problems) = load(&uncommented_template());
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(settings.config, defaults());
}

#[test]
fn actions_that_are_not_keys_are_written_with_an_at_sign() {
    let (_, problems) = load("[keys.reading]\n\"ctrl+r\" = \"register\"");
    assert_eq!(problems, ["keys.reading.ctrl+r"]);
    assert_eq!(parse_chord("@register"), None, "not a key to press");
    let (_, problems) = load("[keys.reading]\n\"ctrl+n\" = \"none\"");
    assert_eq!(problems, ["keys.reading.ctrl+n"], "none is written @none");
}

#[test]
fn a_key_used_while_typing_does_something_rather_than_stand_for_a_key() {
    let (_, problems) = load("[keys.candidates]\n\"x\" = \"shift+space\"");
    assert_eq!(
        problems,
        ["keys.candidates.x"],
        "previous is written @previous"
    );
}

#[test]
fn an_action_works_only_where_it_means_something() {
    let (settings, problems) = load("[keys.reading]\n\"ctrl+k\" = \"@forget\"");
    assert_eq!(problems, ["keys.reading.ctrl+k"]);
    assert_eq!(target(&settings.config.bindings.reading, ctrl('k')), None);
}

#[test]
fn actions_are_written_with_an_at_sign() {
    for action in binding_tables().into_iter().flat_map(actions) {
        assert_eq!(parse_action(format_action(action)), Some(action));
    }
    assert_eq!(format_action(Action::Next), "@next");
    assert_eq!(parse_action("next"), None);
}

#[test]
fn the_plus_key_can_be_written() {
    assert_eq!(parse_chord("+"), Some(plain(Key::Char('+'))));
    assert_eq!(parse_chord("ctrl++"), Some(ctrl('+')));
}

#[test]
fn keys_sent_to_the_application_must_be_named_keys() {
    let (settings, problems) = load(
        "[keys.application]\n\"ctrl+x\" = \"ctrl+c\"\n\"ctrl+y\" = \"f5\"\n\"ctrl+k\" = \"shift+end\"",
    );
    assert_eq!(
        problems,
        ["keys.application.ctrl+x", "keys.application.ctrl+y"]
    );
    let application = &settings.config.bindings.application;
    assert_eq!(sent(application, ctrl('x')), None);
    assert_eq!(
        sent(application, ctrl('k')),
        Some(Chord {
            key: Key::End,
            mods: Modifiers {
                shift: true,
                ..Default::default()
            }
        })
    );
}

/// A shared table and a table of `os` that changes, takes out and adds keys
/// over it.
fn written_for_an_os(os: &str) -> String {
    format!(
        "[keys.application]\n\"ctrl+k\" = \"end\"\n\"ctrl+h\" = \"backspace\"\n\"shift+left\" = \"home\"\n\
         [keys.application.{os}]\n\"ctrl+k\" = \"shift+end\"\n\"ctrl+h\" = \"@none\"\n\"ctrl+u\" = \"home\"\n\"shift+left\" = \"end\"\n"
    )
}

fn shift(key: Key) -> Chord {
    Chord {
        key,
        mods: Modifiers {
            shift: true,
            ..Default::default()
        },
    }
}

#[test]
fn the_table_of_the_running_os_is_written_over_the_shared_one() {
    let Some(os) = Os::RUNNING else {
        return;
    };

    let (settings, problems) = load(&written_for_an_os(os_table(os)));

    assert_eq!(problems, Vec::<String>::new());
    let application = &settings.config.bindings.application;
    assert_eq!(sent(application, ctrl('k')), Some(shift(Key::End)));
    assert_eq!(sent(application, ctrl('h')), None, "taken off on this OS");
    assert_eq!(sent(application, ctrl('u')), Some(plain(Key::Home)));
    assert_eq!(sent(application, shift(Key::Left)), Some(plain(Key::End)));
}

#[test]
fn every_table_is_kept_as_it_is_written_whichever_os_runs() {
    for os in Os::ALL {
        let (settings, _) = load(&written_for_an_os(os_table(os)));

        let tables = &settings.application_tables;
        assert_eq!(
            tables.shared,
            [
                (ctrl('k'), Some(plain(Key::End))),
                (ctrl('h'), Some(plain(Key::Backspace))),
                (shift(Key::Left), Some(plain(Key::Home))),
            ],
            "{os:?}"
        );
        assert_eq!(
            tables.os,
            HashMap::from([(
                os,
                vec![
                    (ctrl('k'), Some(shift(Key::End))),
                    (ctrl('h'), None),
                    (ctrl('u'), Some(plain(Key::Home))),
                    (shift(Key::Left), Some(plain(Key::End))),
                ]
            )]),
            "{os:?}"
        );
    }
}

#[test]
fn a_key_written_twice_in_a_table_is_kept_once_as_the_later() {
    let (settings, _) = load(
        "[keys.application]\n\"ctrl+shift+h\" = \"end\"\n\"shift+ctrl+h\" = \"home\"\n\
         [keys.application.linux]\n\"ctrl+shift+h\" = \"end\"\n\"shift+ctrl+h\" = \"@none\"\n",
    );

    let shift_ctrl_h = Chord {
        key: Key::Char('H'),
        mods: Modifiers {
            ctrl: true,
            shift: true,
            ..Default::default()
        },
    };
    let tables = &settings.application_tables;
    assert_eq!(tables.shared, [(shift_ctrl_h, Some(plain(Key::Home)))]);
    assert_eq!(tables.os[&Os::Linux], [(shift_ctrl_h, None)]);
}

#[test]
fn nothing_written_leaves_every_table_empty() {
    let (settings, _) = load("");

    assert_eq!(settings.application_tables, ApplicationTables::default());
    assert_eq!(settings.registration_tables, RegistrationTables::default());
}

/// A mode table written before the registration table it goes over.
const WRITTEN_FOR_A_MODE: &str = "[keys.registration.abc-mode]\n\"ctrl+k\" = \"@cancel\"\n\"enter\" = \"@none\"\n\
     [keys.registration]\n\"ctrl+k\" = \"@commit\"\n\"ctrl+j\" = \"@cancel\"\n";

#[test]
fn the_table_of_a_mode_is_written_over_the_registration_table_in_that_mode_only() {
    let (settings, problems) = load(WRITTEN_FOR_A_MODE);

    assert_eq!(problems, Vec::<String>::new());
    let bindings = &settings.config.bindings;
    let kana = &bindings.registration_kana;
    assert_eq!(target(kana, ctrl('k')), Some(Action::Commit));
    assert_eq!(target(kana, ctrl('j')), Some(Action::Cancel));
    assert_eq!(target(kana, plain(Key::Enter)), Some(Action::Commit));
    let abc = &bindings.registration_abc;
    assert_eq!(target(abc, ctrl('k')), Some(Action::Cancel));
    assert_eq!(target(abc, ctrl('j')), Some(Action::Cancel));
    assert_eq!(
        target(abc, plain(Key::Enter)),
        None,
        "taken off in ABC mode"
    );
}

#[test]
fn the_registration_tables_are_kept_as_they_are_written() {
    let (settings, _) = load(WRITTEN_FOR_A_MODE);

    let press = |chord, to| (chord, Gesture::Press, to);
    assert_eq!(
        settings.registration_tables,
        RegistrationTables {
            shared: vec![
                press(ctrl('k'), Some(Action::Commit)),
                press(ctrl('j'), Some(Action::Cancel)),
            ],
            modes: HashMap::from([(
                Mode::Abc,
                vec![
                    press(ctrl('k'), Some(Action::Cancel)),
                    press(plain(Key::Enter), None),
                ]
            )]),
        }
    );
}

#[test]
fn the_kana_key_is_bound_in_the_registration_table_beside_the_table_of_kana_mode() {
    let (settings, problems) = load(&format!(
        "[keys.registration]\nkana = \"@none\"\n[keys.registration.{}]\n\"ctrl+k\" = \"@commit\"\n",
        mode_table(Mode::Kana)
    ));

    assert_eq!(problems, Vec::<String>::new());
    let bindings = &settings.config.bindings;
    for scene in [&bindings.registration_kana, &bindings.registration_abc] {
        assert_eq!(target(scene, plain(Key::Kana)), None);
    }
    assert_eq!(
        target(&bindings.registration_kana, ctrl('k')),
        Some(Action::Commit)
    );
}

#[test]
fn the_key_an_application_pastes_with_itself_is_told_of_when_bound_to_paste() {
    let (settings, problems) = Settings::load(
        "[keys.registration]\n\"cmd+v\" = \"@paste\"\n\
         [keys.registration.kana-mode]\n\"cmd+v\" = \"@paste\"\n\"ctrl+v\" = \"@paste\"\n",
        Path::new("/nonexistent"),
    );

    let problems: Vec<_> = problems.into_iter().map(|p| (p.item, p.kind)).collect();
    if cfg!(target_os = "macos") {
        assert_eq!(
            problems,
            [
                (
                    "keys.registration.cmd+v".to_owned(),
                    ProblemKind::PastedByApplication
                ),
                (
                    "keys.registration.kana-mode.cmd+v".to_owned(),
                    ProblemKind::PastedByApplication
                ),
            ]
        );
    } else {
        assert_eq!(problems, []);
    }
    assert_eq!(
        settings.registration_tables.shared,
        [(cmd('v'), Gesture::Press, Some(Action::Paste))],
        "the binding is kept: it is the user's to change"
    );
}

/// The host pastes once the key is handled, after the character a held key
/// types, so pasting on a held key would paste in the wrong place.
#[test]
fn paste_cannot_be_bound_to_a_key_held() {
    let (settings, problems) = Settings::load(
        "[keys.registration]\n\"space#hold\" = \"@paste\"\n",
        Path::new("/nonexistent"),
    );

    let problems: Vec<_> = problems.into_iter().map(|p| (p.item, p.kind)).collect();
    assert_eq!(
        problems,
        [(
            "keys.registration.space#hold".to_owned(),
            ProblemKind::ActionNotHeld("@paste".to_owned())
        )]
    );
    assert!(settings.registration_tables.shared.is_empty());
}

#[test]
fn only_a_mode_names_a_table_inside_the_registration_table() {
    let (settings, problems) = Settings::load(
        "[keys.registration.kana]\n\"ctrl+k\" = \"@commit\"\n\
         [keys.registration.abc-mode]\n\"tab\" = \"@complete\"\n\"ctrl+j\" = 1\n\"ctrl+k\" = \"@commit\"\n",
        Path::new("/nonexistent"),
    );

    let problems: Vec<_> = problems.into_iter().map(|p| (p.item, p.kind)).collect();
    assert_eq!(
        problems,
        [
            (
                "keys.registration.kana".to_owned(),
                ProblemKind::UnknownItem
            ),
            (
                "keys.registration.abc-mode.tab".to_owned(),
                ProblemKind::ActionNotHere("@complete".to_owned())
            ),
            (
                "keys.registration.abc-mode.ctrl+j".to_owned(),
                ProblemKind::NotAString
            ),
        ]
    );
    assert_eq!(
        settings.registration_tables.modes[&Mode::Abc],
        [(ctrl('k'), Gesture::Press, Some(Action::Commit))],
        "only what can be read is kept"
    );
}

#[test]
fn a_mode_table_is_only_read_inside_the_registration_table() {
    let (settings, problems) = load("[keys.\"registration.abc-mode\"]\nenter = \"@cancel\"\n");

    assert_eq!(problems, ["keys.registration.abc-mode"]);
    assert_eq!(
        target(
            &settings.config.bindings.registration_abc,
            plain(Key::Enter)
        ),
        Some(Action::Commit)
    );
}

#[test]
fn the_registration_table_lists_what_both_modes_bind_alike() {
    let (settings, _) = load(WRITTEN_FOR_A_MODE);
    let bindings = &settings.config.bindings;

    let shared = bindings_table(bindings, "registration");
    let abc = bindings_table(bindings, &format!("registration.{}", mode_table(Mode::Abc)));

    let line = |key: &str, to: &str| (key.to_owned(), to.to_owned());
    assert!(shared.contains(&line("ctrl+j", "@cancel")));
    assert!(
        !shared
            .iter()
            .any(|(key, _)| key == "ctrl+k" || key == "enter")
    );
    assert!(abc.contains(&line("ctrl+k", "@cancel")));
    assert!(!abc.iter().any(|(key, _)| key == "enter"));
}

#[test]
fn the_template_shows_a_table_for_each_mode_of_the_registration() {
    for mode in [Mode::Kana, Mode::Abc].map(mode_table) {
        assert!(
            TEMPLATE.contains(&format!("#[keys.registration.{mode}]")),
            "{mode}"
        );
    }
}

#[test]
fn a_table_of_another_os_is_not_used_but_its_mistakes_are_reported() {
    for os in Os::ALL.into_iter().filter(|os| Some(*os) != Os::RUNNING) {
        let table = os_table(os);
        let text = format!(
            "[keys.application.{table}]\n\"ctrl+k\" = \"end\"\n\"ctrl+y\" = \"f5\"\n\"left-shift\" = \"enter\"\n\"nowhere\" = \"end\"\n\"ctrl+j\" = 1\n"
        );

        let (settings, problems) = load(&text);

        assert_eq!(
            problems,
            [
                format!("keys.application.{table}.ctrl+y"),
                format!("keys.application.{table}.left-shift"),
                format!("keys.application.{table}.nowhere"),
                format!("keys.application.{table}.ctrl+j"),
            ]
        );
        assert_eq!(sent(&settings.config.bindings.application, ctrl('k')), None);
        assert_eq!(
            settings.application_tables.os[&os],
            [(ctrl('k'), Some(plain(Key::End)))],
            "only what can be read is kept"
        );
    }
}

#[test]
fn only_an_os_names_a_table_inside_the_application_table() {
    let (_, problems) = Settings::load(
        "[keys.application.beos]\n\"ctrl+k\" = \"end\"\n[keys.reading.macos]\n\"ctrl+k\" = \"@end\"\n",
        Path::new("/nonexistent"),
    );

    let problems: Vec<_> = problems.into_iter().map(|p| (p.item, p.kind)).collect();
    assert_eq!(
        problems,
        [
            ("keys.application.beos".to_owned(), ProblemKind::UnknownItem),
            ("keys.reading.macos".to_owned(), ProblemKind::NotAString),
        ]
    );
}

#[test]
fn the_template_shows_a_table_for_each_os() {
    for os in Os::ALL.map(os_table) {
        assert!(
            TEMPLATE.contains(&format!("#[keys.application.{os}]")),
            "{os}"
        );
    }
}

#[test]
fn the_template_states_the_remaps_of_every_os() {
    let (settings, problems) = load(&uncommented_template());
    assert_eq!(problems, Vec::<String>::new());

    let tables = &settings.application_tables;
    for os in Os::ALL {
        let mut remaps: Vec<Remap> = Vec::new();
        let own = tables.os.get(&os).into_iter().flatten();
        for &(from, to) in tables.shared.iter().chain(own) {
            remaps.retain(|r| r.from != from);
            remaps.extend(to.map(|to| Remap { from, to }));
        }

        assert_eq!(remaps, kanaemi_core::default_remaps(Some(os)), "{os:?}");
    }
}

#[test]
fn a_shifted_letter_is_written_lower_case_but_matches_the_capital() {
    assert_eq!(
        parse_chord("shift+a"),
        Some(Chord {
            key: Key::Char('A'),
            mods: Modifiers {
                shift: true,
                ..Default::default()
            }
        })
    );
}

#[test]
fn only_keys_a_host_can_send_go_to_the_application() {
    let (_, problems) = load("[keys.application]\n\"ctrl+h\" = \"left-shift\"");
    assert_eq!(problems, ["keys.application.ctrl+h"]);
}

#[test]
fn a_modifier_key_cannot_be_sent_to_the_application_as_another() {
    for key in ["left-shift", "right-cmd", "left-alt"] {
        let text = format!("[keys.application]\n\"{key}\" = \"enter\"");
        let (_, problems) = Settings::load(&text, Path::new("/nonexistent"));
        let kinds: Vec<_> = problems.into_iter().map(|p| p.kind).collect();
        assert_eq!(kinds, [ProblemKind::ModifierKey], "{key}");
    }
    let (_, problems) = load("[keys.application]\n\"left-shift#tap\" = \"enter\"");
    assert_eq!(problems, ["keys.application.left-shift#tap"]);
}

#[test]
fn a_tap_is_written_after_a_modifier_key_pressed_alone() {
    assert_eq!(
        parse_binding_key("left-shift#tap"),
        Some((plain(Key::ShiftLeft), Gesture::Tap))
    );
    assert_eq!(
        parse_binding_key("left-shift"),
        Some((plain(Key::ShiftLeft), Gesture::Press))
    );
    assert_eq!(
        parse_binding_key("ctrl+h"),
        Some((ctrl('h'), Gesture::Press))
    );
    assert_eq!(
        parse_binding_key("#"),
        Some((plain(Key::Char('#')), Gesture::Press))
    );
    for text in [
        "space#tap",
        "a#tap",
        "ctrl+left-shift#tap",
        "left-shift#hold",
        "left-shift#",
        "#tap",
    ] {
        assert_eq!(parse_binding_key(text), None, "{text}");
    }
}

#[test]
fn a_hold_is_written_after_a_key_that_types_a_character() {
    for (text, key) in [
        ("space#hold", Key::Space),
        (";#hold", Key::Char(';')),
        ("a#hold", Key::Char('a')),
        ("##hold", Key::Char('#')),
    ] {
        assert_eq!(
            parse_binding_key(text),
            Some((plain(key), Gesture::Hold)),
            "{text}"
        );
    }
    assert_eq!(
        parse_binding_key("shift+a#hold").map(|(c, g)| (c.key, g)),
        Some((Key::Char('A'), Gesture::Hold))
    );
    for text in [
        "henkan#hold",
        "enter#hold",
        "ctrl+a#hold",
        "cmd+space#hold",
        "left-shift#hold",
        "#hold",
    ] {
        assert_eq!(parse_binding_key(text), None, "{text}");
    }
}

#[test]
fn a_hold_is_bound_beside_the_key_pressed_alone() {
    let (settings, problems) = load("[keys.reading]\n\"space#hold\" = \"@begin\"");
    assert_eq!(problems, Vec::<String>::new());
    let reading = &settings.config.bindings.reading;
    let held = reading
        .iter()
        .find(|b| b.from == plain(Key::Space) && b.gesture == Gesture::Hold)
        .map(|b| b.to);
    assert_eq!(held, Some(Action::Begin));
    assert_eq!(target(reading, plain(Key::Space)), Some(Action::Next));
    let written = bindings_table(&settings.config.bindings, "reading");
    assert!(written.contains(&("space#hold".to_owned(), "@begin".to_owned())));
}

#[test]
fn a_modifier_key_is_bound_to_its_press_and_to_its_tap_apart() {
    let (settings, problems) =
        load("[keys.kana]\n\"left-shift\" = \"@kana\"\n\"left-shift#tap\" = \"@none\"");
    assert_eq!(problems, Vec::<String>::new());
    let kana = &settings.config.bindings.kana;
    assert_eq!(target(kana, plain(Key::ShiftLeft)), Some(Action::Kana));
    assert_eq!(tapped(kana, Key::ShiftLeft), None);
}

#[test]
fn a_capital_letter_switching_to_abc_mode_can_be_turned_off() {
    assert!(defaults().abc_on_capital);
    let (settings, problems) = load("[keys]\nabc_on_capital = false");
    assert_eq!(problems, Vec::<String>::new());
    assert!(!settings.config.abc_on_capital);
    let (settings, problems) = load("[keys]\nabc_on_capital = \"no\"");
    assert_eq!(problems, ["keys.abc_on_capital"]);
    assert!(settings.config.abc_on_capital);
}

#[test]
fn how_long_a_tap_may_last_is_a_number_of_milliseconds() {
    let (settings, problems) = load("[keys]\ntap_timeout_ms = 500");
    assert_eq!(problems, Vec::<String>::new());
    assert_eq!(settings.config.tap_timeout_ms, 500);
    for value in ["0", "-1", "\"500\"", "1.5"] {
        let (settings, problems) = load(&format!("[keys]\ntap_timeout_ms = {value}"));
        assert_eq!(problems, ["keys.tap_timeout_ms"], "{value}");
        assert_eq!(
            settings.config.tap_timeout_ms,
            defaults().tap_timeout_ms,
            "{value}"
        );
    }
}

#[test]
fn a_missing_file_is_created_from_the_template() {
    let dir = temp_dir("create").join("nested");
    assert_eq!(read_or_create(&dir).unwrap(), TEMPLATE);
    assert_eq!(fs::read_to_string(dir.join(FILE_NAME)).unwrap(), TEMPLATE);
}

#[test]
fn an_existing_file_is_read_and_kept() {
    let dir = temp_dir("existing");
    fs::write(dir.join(FILE_NAME), "mode_indicator = false\n").unwrap();
    assert_eq!(read_or_create(&dir).unwrap(), "mode_indicator = false\n");
}

#[test]
fn chords_are_written_back_the_way_they_are_read() {
    for text in [
        "ctrl+h",
        "shift+space",
        "ctrl+cmd+alt+shift+left",
        "f12",
        ";",
        "+",
        "ctrl++",
        "right-shift",
        "right-shift#tap",
        "ctrl+right-shift",
        "shift+a",
        "#",
    ] {
        let (settings, problems) = load(&format!("[keys.reading]\n{text:?} = \"@commit\""));
        assert_eq!(problems, Vec::<String>::new(), "{text}");

        let written = bindings_table(&settings.config.bindings, "reading");

        assert!(
            written.contains(&(text.to_owned(), "@commit".to_owned())),
            "{text}: {written:?}"
        );
    }
}

#[test]
fn the_bindings_tables_are_written_as_the_file_writes_them() {
    let bindings = Config::default().bindings;

    let reading = bindings_table(&bindings, "reading");
    let application = bindings_table(&bindings, APPLICATION_TABLE);

    assert!(reading.contains(&("space".to_owned(), "@next".to_owned())));
    assert!(application.contains(&("ctrl+m".to_owned(), "enter".to_owned())));
    assert_eq!(bindings_table(&bindings, "nowhere"), []);
}

#[test]
fn each_table_offers_only_the_actions_that_work_there() {
    assert!(actions("candidates").contains(&Action::Forget));
    assert!(!actions("reading").contains(&Action::Forget));
    assert_eq!(
        actions("kana"),
        [
            Action::Abc,
            Action::Kana,
            Action::Begin,
            Action::UndoCommit,
            Action::RereadKana
        ]
    );
    assert!(!actions("candidates").contains(&Action::UndoCommit));
    assert!(actions("reading").contains(&Action::RereadKana));
    assert!(!actions("candidates").contains(&Action::RereadKana));
    assert!(!actions("registration").contains(&Action::RereadKana));
    assert!(actions("registration").contains(&Action::Paste));
    for table in ["reading", "completion", "candidates", "kana"] {
        assert!(!actions(table).contains(&Action::Paste), "{table}");
    }
    assert_eq!(actions("abc"), [Action::Abc, Action::Kana]);
    assert_eq!(actions(APPLICATION_TABLE), []);
}

#[test]
fn a_problem_says_what_kind_it_is() {
    let (_, problems) = Settings::load(
        "[keys.reading]\n\"nowhere\" = \"@next\"",
        Path::new("/nonexistent"),
    );
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].item, "keys.reading.nowhere");
    assert_eq!(
        problems[0].kind,
        ProblemKind::UnknownKey("nowhere".to_owned())
    );
}

#[test]
fn keys_can_switch_modes_while_nothing_is_typed() {
    let (settings, problems) = load(
        "[keys.kana]\n\"l\" = \"@abc\"\n[keys.abc]\n\"ctrl+j\" = \"@kana\"\n\"x\" = \"@commit\"",
    );
    assert_eq!(problems, ["keys.abc.x"]);
    let bindings = &settings.config.bindings;
    assert_eq!(
        target(&bindings.kana, plain(Key::Char('l'))),
        Some(Action::Abc)
    );
    assert_eq!(target(&bindings.abc, ctrl('j')), Some(Action::Kana));
}

#[test]
fn shift_taps_and_the_jis_keys_are_bound_like_other_keys() {
    let (settings, problems) =
        load("[keys.reading]\n\"right-shift#tap\" = \"@next\"\n[keys.kana]\n\"eisu\" = \"@none\"");
    assert_eq!(problems, Vec::<String>::new());
    let bindings = &settings.config.bindings;
    assert_eq!(
        tapped(&bindings.reading, Key::ShiftRight),
        Some(Action::Next)
    );
    assert_eq!(target(&bindings.kana, plain(Key::Eisu)), None);
}

#[test]
fn begin_is_bound_to_semicolon_where_a_reading_can_be_started_or_marked() {
    let bindings = defaults().bindings;
    for (table, scene) in [
        ("kana", &bindings.kana),
        ("reading", &bindings.reading),
        ("candidates", &bindings.candidates),
        ("registration in kana mode", &bindings.registration_kana),
        ("registration in ABC mode", &bindings.registration_abc),
    ] {
        assert_eq!(
            target(scene, plain(Key::Char(';'))),
            Some(Action::Begin),
            "{table}"
        );
    }
    assert_eq!(target(&bindings.abc, plain(Key::Char(';'))), None);
}

#[test]
fn begin_is_written_at_begin_and_cannot_be_bound_in_abc_mode() {
    assert_eq!(format_action(Action::Begin), "@begin");
    let (settings, problems) =
        load("[keys.kana]\n\";\" = \"@none\"\n\"q\" = \"@begin\"\n[keys.abc]\n\"q\" = \"@begin\"");
    assert_eq!(problems, ["keys.abc.q"]);
    let kana = &settings.config.bindings.kana;
    assert_eq!(target(kana, plain(Key::Char('q'))), Some(Action::Begin));
    assert_eq!(target(kana, plain(Key::Char(';'))), None);
}

#[test]
fn picking_a_candidate_by_number_is_an_action() {
    let (settings, problems) = load("[keys.candidates]\n\"a\" = \"@select-1\"\n\"1\" = \"@none\"");
    assert_eq!(problems, Vec::<String>::new());
    let candidates = &settings.config.bindings.candidates;
    assert_eq!(
        target(candidates, plain(Key::Char('a'))),
        Some(Action::Pick(0))
    );
    assert_eq!(target(candidates, plain(Key::Char('1'))), None);
    let (_, problems) = load("[keys.candidates]\n\"a\" = \"@select-10\"");
    assert_eq!(problems, ["keys.candidates.a"]);
}

#[test]
fn every_named_key_can_be_listed_and_read() {
    let names = key_names();
    for name in [
        "left-shift",
        "eisu",
        "henkan",
        "zenkaku-hankaku",
        "caps-lock",
        "space",
        "f1",
        "f12",
    ] {
        assert!(names.contains(&name.to_owned()), "{name}");
    }
    for name in &names {
        assert!(parse_chord(name).is_some(), "{name}");
    }
}

#[test]
fn the_template_names_every_key_that_can_be_written() {
    let how_to_write_keys: String = TEMPLATE
        .lines()
        .skip_while(|line| !line.starts_with("# キーの書き方"))
        .take_while(|line| line.starts_with('#'))
        .collect();
    for name in key_names() {
        // The function keys are named together, as f1〜f12.
        let written = match name.strip_prefix('f') {
            Some(n) if n.parse::<u8>().is_ok() => "f1〜f12".to_owned(),
            _ => name.clone(),
        };
        assert!(how_to_write_keys.contains(&written), "{name}");
    }
}

#[test]
fn every_modifier_tap_has_a_name_on_each_side() {
    let (settings, problems) = load(
        "[keys.kana]\n\"left-ctrl#tap\" = \"@abc\"\n\"right-cmd#tap\" = \"@abc\"\n\"left-alt#tap\" = \"@abc\"\n[keys.application]\n\"right-ctrl\" = \"enter\"",
    );
    assert_eq!(problems, ["keys.application.right-ctrl"]);
    let kana = &settings.config.bindings.kana;
    for key in [Key::CtrlLeft, Key::CmdRight, Key::AltLeft] {
        assert_eq!(tapped(kana, key), Some(Action::Abc), "{key:?}");
    }
}

#[test]
fn an_invalid_romaji_line_is_reported_by_its_number() {
    let dir = temp_dir("romaji-lines");
    fs::create_dir_all(dir.join("romaji")).unwrap();
    fs::write(dir.join("romaji").join("mine.tsv"), "ka\tか\nbad line\n").unwrap();
    let (_, problems) = Settings::load("[romaji]\ntables = [\"mine.tsv\"]", &dir);
    assert_eq!(
        problems[0].kind,
        ProblemKind::RomajiInvalidLines {
            table: "mine.tsv".to_owned(),
            lines: vec![2],
        }
    );
}

#[test]
fn every_sendable_key_is_a_remap_target_and_nothing_else_named_is() {
    for name in key_names() {
        let (_, problems) = load(&format!(
            "[keys.{APPLICATION_TABLE}]\n\"ctrl+h\" = \"{name}\"\n"
        ));
        assert_eq!(
            problems.is_empty(),
            sendable_keys().contains(&name.as_str()),
            "{name}"
        );
    }
}

#[test]
fn every_bindings_table_reads_and_takes_a_binding_out() {
    for table in binding_tables() {
        let (_, problems) = load(&format!("[keys.{table}]\n\"ctrl+h\" = \"{UNBOUND}\"\n"));
        assert!(problems.is_empty(), "{table}: {problems:?}");
    }
    let (_, problems) = load("[keys.nowhere]\n");
    assert!(!problems.is_empty());
}

#[test]
fn a_dictionary_outside_the_dictionaries_folder_cannot_be_listed() {
    for name in ["../custom.tsv", "/etc/passwd", "sub/../../x.tsv"] {
        let text = format!("dictionaries = [\"a.tsv\", {name:?}]");

        let (settings, problems) = Settings::load(&text, Path::new("/base"));

        let kinds: Vec<_> = problems.into_iter().map(|p| (p.item, p.kind)).collect();
        assert_eq!(
            kinds,
            [(
                "dictionaries".to_owned(),
                ProblemKind::OutsideFolder(name.to_owned())
            )],
            "{name}"
        );
        assert_eq!(settings.dictionaries, None, "{name}");
    }
}

#[test]
fn a_romaji_table_outside_the_romaji_folder_cannot_be_listed() {
    let dir = temp_dir("romaji-outside");
    fs::write(dir.join("outside.tsv"), "qq\tくく\n").unwrap();
    let outside = dir.join("outside.tsv").display().to_string();
    for name in ["../outside.tsv", outside.as_str()] {
        let text = format!("[romaji]\ntables = [\"hepburn\", {name:?}]");

        let (settings, problems) = Settings::load(&text, &dir);

        let kinds: Vec<_> = problems.into_iter().map(|p| (p.item, p.kind)).collect();
        assert_eq!(
            kinds,
            [(
                "romaji.tables".to_owned(),
                ProblemKind::OutsideFolder(name.to_owned())
            )],
            "{name}"
        );
        assert_eq!(settings.romaji_tables, None, "{name}");
        assert_eq!(settings.config.romaji, default_romaji_table(), "{name}");
    }
}

#[test]
fn reading_a_romaji_table_by_a_name_outside_the_romaji_folder_fails() {
    let dir = temp_dir("romaji-read-outside");
    fs::write(dir.join("outside.tsv"), "qq\tくく\n").unwrap();

    let read = read_romaji_table(&dir, "../outside.tsv");

    assert_eq!(read.unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
}

#[test]
fn the_template_names_the_modifiers_of_both_keyboard_families() {
    assert!(TEMPLATE.contains("Ctrl・Cmd（Win）・Option（Alt）"));
}

#[test]
fn the_windows_jis_keys_are_bound_like_other_keys() {
    let (settings, problems) =
        load("[keys.reading]\n\"henkan\" = \"@commit\"\n[keys.abc]\n\"muhenkan\" = \"@kana\"");
    assert_eq!(problems, Vec::<String>::new());
    let bindings = &settings.config.bindings;
    assert_eq!(
        target(&bindings.reading, plain(Key::Henkan)),
        Some(Action::Commit)
    );
    assert_eq!(
        target(&bindings.abc, plain(Key::Muhenkan)),
        Some(Action::Kana)
    );
}

#[test]
fn the_template_says_that_a_written_dictionary_list_replaces_the_folder_default() {
    let comment: String = TEMPLATE
        .lines()
        .skip_while(|line| !line.starts_with("# 辞書の一覧"))
        .take_while(|line| !line.starts_with("#dictionaries"))
        .collect();
    assert!(comment.contains("代わり"), "{comment}");
    assert!(comment.contains("フォルダの辞書も書く"), "{comment}");
}

// Robustness: whatever the settings file holds, it loads without panicking,
// as a file that cannot be read loads as one that writes nothing.

/// Where a setting may be written, with the keys each place may hold, known
/// or not.
const PLACES: &[(&str, &[&str])] = &[
    (
        "",
        &["dictionaries", "mode_indicator", "marks", "keys", "unknown"],
    ),
    (
        "marks",
        &[
            "reading",
            "candidate",
            "okurigana",
            "registration",
            "cursor",
            "hold",
            "unknown",
        ],
    ),
    ("romaji", &["tables", "keep_unfinished", "unknown"]),
    ("control", &["port", "unknown"]),
    ("ranking", &["model", "unknown"]),
    ("functions", &["disabled", "unknown"]),
    (
        "keys",
        &[
            "pass_while_composing",
            "send_except",
            "tap_timeout_ms",
            "abc_on_capital",
            "kana",
            "unknown",
        ],
    ),
    ("keys.kana", BINDING_KEYS),
    ("keys.reading", BINDING_KEYS),
    ("keys.completion", BINDING_KEYS),
    ("keys.candidates", BINDING_KEYS),
    ("keys.registration", BINDING_KEYS),
    ("keys.registration.kana-mode", BINDING_KEYS),
    ("keys.registration.abc-mode", BINDING_KEYS),
    ("keys.registration.unknown", BINDING_KEYS),
    ("keys.abc", BINDING_KEYS),
    ("keys.application", BINDING_KEYS),
    ("keys.application.macos", BINDING_KEYS),
    ("keys.application.windows", BINDING_KEYS),
    ("keys.application.linux", BINDING_KEYS),
    ("keys.application.unknown", BINDING_KEYS),
    ("keys.unknown", BINDING_KEYS),
];

#[rustfmt::skip]
const BINDING_KEYS: &[&str] = &[
    "a", ";", "ctrl+j", "shift+space", "cmd+ctrl+alt+shift+a", "left-shift#tap", "space#hold",
    "a#hold", "ctrl+left-shift", "left-shift", "f12", "f13", "ctrl+", "+", "#tap", "", "あ",
];

#[rustfmt::skip]
const VALUES: &[&str] = &[
    "true", "0", "-1", "1", "65535", "65536", "9223372036854775807", "1.5", "nan", "{}", "[]",
    "\"\"", "\"x\"", "\"\\t\"", "\"›\"", "\"@begin\"", "\"@none\"", "\"@select-1\"",
    "\"@select-10\"", "\"@forget\"", "\"ctrl+h\"", "\"left-shift\"", "\"f12\"", "\"x+y\"",
    "[\"custom\"]", "[\"builtin:date\"]", "[\"builtin:unknown\"]", "[\"../x.tsv\"]",
    "[\"/x.tsv\"]", "[\"sub/a.tsv\"]", "[\"custom\", \"custom\"]", "[\"hepburn\", \"azik\"]",
    "[\"unknown\"]", "[\"cmd\", \"ctrl\", \"alt\"]", "[\"shift\"]", "[1]", "{ a = 1 }",
    "[\"com.mitchellh.ghostty\", \"WindowsTerminal.exe\"]",
];

fn settings_text() -> impl Strategy<Value = String> {
    let place = proptest::sample::select(PLACES).prop_flat_map(|(name, keys)| {
        let entries = btree_map(
            proptest::sample::select(keys),
            proptest::sample::select(VALUES),
            0..6,
        );
        (Just(name), entries)
    });
    vec(place, 0..6).prop_map(|mut places| {
        // The top level first and each table once, so that most files are
        // TOML and reach the reading of each setting.
        places.sort_by_key(|(name, _)| *name);
        places.dedup_by_key(|(name, _)| *name);
        let mut text = String::new();
        for (name, entries) in places {
            if !name.is_empty() {
                text.push_str(&format!("[{name}]\n"));
            }
            for (key, value) in entries {
                text.push_str(&format!("{key:?} = {value}\n"));
            }
        }
        text
    })
}

proptest! {
    #[test]
    fn any_settings_file_loads_without_panicking(
        text in prop_oneof![settings_text(), any::<String>()],
    ) {
        Settings::load(&text, Path::new("/nonexistent"));
    }
}

#[test]
fn tab_completes_the_reading_and_goes_back_to_it_while_choosing() {
    let (settings, problems) = load("[keys.reading]\n\"ctrl+i\" = \"@complete\"");
    assert_eq!(problems, Vec::<String>::new());
    let reading = &settings.config.bindings.reading;
    assert_eq!(target(reading, ctrl('i')), Some(Action::Complete));
    assert_eq!(target(reading, plain(Key::Tab)), Some(Action::Complete));
    assert_eq!(
        target(reading, parse_chord("shift+tab").unwrap()),
        Some(Action::CompletePrevious)
    );
    assert_eq!(
        parse_action("@complete-previous"),
        Some(Action::CompletePrevious)
    );
    let candidates = &settings.config.bindings.candidates;
    assert_eq!(target(candidates, plain(Key::Tab)), Some(Action::Complete));
    assert_eq!(
        target(candidates, parse_chord("shift+tab").unwrap()),
        Some(Action::CompletePrevious)
    );
    for table in ["registration", "kana", "abc"] {
        assert!(!actions(table).contains(&Action::Complete), "{table}");
    }
    let completion = &settings.config.bindings.completion;
    assert_eq!(target(completion, plain(Key::Down)), Some(Action::Complete));
    assert_eq!(
        target(completion, plain(Key::Char('1'))),
        Some(Action::Pick(0))
    );
    let (settings, problems) =
        load("[keys.completion]\n\"ctrl+n\" = \"@none\"\n\"ctrl+j\" = \"@select-2\"");
    assert_eq!(problems, Vec::<String>::new());
    let completion = &settings.config.bindings.completion;
    assert_eq!(target(completion, ctrl('n')), None);
    assert_eq!(target(completion, ctrl('j')), Some(Action::Pick(1)));
    let (_, problems) = load("[keys.completion]\n\"x\" = \"@forget\"");
    assert_eq!(problems, ["keys.completion.x"]);
    let (_, problems) = load("[keys.registration]\n\"tab\" = \"@complete\"");
    assert_eq!(problems, ["keys.registration.tab"]);
}
