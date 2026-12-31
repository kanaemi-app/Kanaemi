use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use kanaemi_core::Converter;
use kanaemi_engine::{
    CandidateFacts, ContextModel, Engine, RankingInput, RankingTuning, Slot, TextDictionary,
    context_feature_indices,
};

use crate::common::{Discard, Learn, Notations, dictionary, model};

fn engine(text: &str) -> Engine {
    let mut engine = Engine::new(
        [Slot::UserCustom, Slot::Dictionary(dictionary(text))],
        TextDictionary::parse_user_custom("").0,
        Discard,
    );
    engine.set_functions(Notations::shared());
    engine
}

fn surfaces(engine: &Engine, reading: &str) -> Vec<String> {
    engine
        .convert(reading, None)
        .into_iter()
        .map(|c| c.surface)
        .collect()
}

const KISHA: &str = "きしゃ\t記者\t\t10\nきしゃ\t汽車\t\t20\nきしゃ\t貴社\t\t30\n";

#[test]
fn a_model_ranks_every_candidate_by_its_score() {
    let mut e = engine(KISHA);
    e.set_model(Some(model(
        16,
        &[("s\u{1f}貴社", 2.0), ("s\u{1f}汽車", 1.0)],
    )));
    assert_eq!(surfaces(&e, "きしゃ"), ["貴社", "汽車", "記者"]);
}

#[test]
fn equal_scores_fall_back_to_dictionary_order_and_cost() {
    let mut e = engine(KISHA);
    e.set_model(Some(model(16, &[])));
    assert_eq!(surfaces(&e, "きしゃ"), ["記者", "汽車", "貴社"]);
}

#[test]
fn with_a_model_the_history_counts_only_through_its_weights() {
    let mut e = engine(KISHA);
    e.set_model(Some(model(16, &[])));
    e.commit("きしゃ", "貴社");
    assert_eq!(surfaces(&e, "きしゃ"), ["記者", "汽車", "貴社"]);
    e.set_model(Some(model(16, &[("hl\u{1f}1", 5.0)])));
    assert_eq!(surfaces(&e, "きしゃ")[0], "貴社");
}

#[test]
fn the_residual_in_effect_says_how_much_the_candidate_s_own_commits_count() {
    let mut e = engine(KISHA);
    let base = model(16, &[("hl\u{1f}1", 5.0), ("s\u{1f}汽車", 1.0)]);
    e.set_model(Some(base.clone()));
    e.commit("きしゃ", "記者");
    assert_eq!(surfaces(&e, "きしゃ")[0], "記者");
    let silent = |base: &Arc<_>, scale| {
        Some(Arc::new(
            ContextModel::from_weights(base, 10, vec![0.0; 1024], scale).unwrap(),
        ))
    };
    e.set_context_model(silent(&base, 1.0));
    assert_eq!(surfaces(&e, "きしゃ")[0], "記者");
    e.set_context_model(silent(&base, 0.0));
    assert_eq!(
        surfaces(&e, "きしゃ")[0],
        "汽車",
        "the commit of 記者 no longer counts"
    );
    e.set_context_model(silent(&model(16, &[]), 0.0));
    assert_eq!(
        surfaces(&e, "きしゃ")[0],
        "記者",
        "a residual for another base changes nothing"
    );
}

#[test]
fn the_settings_history_scale_counts_over_the_residual_s_and_without_one() {
    let mut e = engine(KISHA);
    let base = model(16, &[("hl\u{1f}1", 5.0), ("s\u{1f}汽車", 1.0)]);
    e.set_model(Some(base.clone()));
    e.commit("きしゃ", "記者");
    let scaled = |scale| RankingTuning {
        history_scale: scale,
        context_strength: 1.0,
    };
    e.set_tuning(scaled(Some(0.0)));
    assert_eq!(
        surfaces(&e, "きしゃ")[0],
        "汽車",
        "without a residual, the settings alone scale the commit"
    );
    e.set_tuning(scaled(None));
    assert_eq!(surfaces(&e, "きしゃ")[0], "記者");
    e.set_context_model(Some(Arc::new(
        ContextModel::from_weights(&base, 10, vec![0.0; 1024], 0.0).unwrap(),
    )));
    assert_eq!(surfaces(&e, "きしゃ")[0], "汽車", "the residual's scale");
    e.set_tuning(scaled(Some(1.0)));
    assert_eq!(
        surfaces(&e, "きしゃ")[0],
        "記者",
        "the settings count over the residual"
    );
}

#[test]
fn the_context_strength_multiplies_the_residual_s_score() {
    let mut e = engine(KISHA);
    let base = model(16, &[("s\u{1f}汽車", 1.0)]);
    e.set_model(Some(base.clone()));
    e.type_text("鉄道の");
    let input = RankingInput {
        reading: "きしゃ",
        history: &[],
        context: "鉄道の",
    };
    let candidate = CandidateFacts {
        surface: "記者".into(),
        dictionary: 0,
        cost: 0,
        built: false,
        template: None,
    };
    let indices = context_feature_indices(&input, &candidate, 10);
    let mut weights = vec![0.0; 1024];
    for &i in &indices {
        weights[i] += 0.6 / indices.len() as f32;
    }
    e.set_context_model(Some(Arc::new(
        ContextModel::from_weights(&base, 10, weights, 1.0).unwrap(),
    )));
    let strength = |strength| RankingTuning {
        history_scale: None,
        context_strength: strength,
    };
    assert_eq!(
        surfaces(&e, "きしゃ")[0],
        "汽車",
        "0.6 for 記者 against 1 for 汽車"
    );
    e.set_tuning(strength(2.0));
    assert_eq!(surfaces(&e, "きしゃ")[0], "記者", "1.2 against 1");
    e.set_tuning(strength(0.0));
    assert_eq!(
        surfaces(&e, "きしゃ")[0],
        "汽車",
        "the residual is silenced"
    );
}

#[test]
fn with_a_model_a_number_committed_counts_for_every_number_of_its_item() {
    let mut e = engine("{}こ\t{kanji}個\n{}こ\t{}個\n");
    e.set_model(Some(model(16, &[("hl\u{1f}1", 5.0)])));
    assert_eq!(surfaces(&e, "5こ")[0], "5個");
    e.commit("3こ", "三個");
    assert_eq!(surfaces(&e, "5こ")[0], "五個");
}

#[test]
fn the_committed_text_is_the_context_until_the_focus_moves() {
    let mut e = engine(KISHA);
    e.set_model(Some(model(16, &[("a\u{1f}の\u{1f}汽車", 5.0)])));
    e.type_text("鉄道の");
    assert_eq!(surfaces(&e, "きしゃ")[0], "汽車");
    e.move_focus();
    assert_eq!(surfaces(&e, "きしゃ")[0], "記者");
}

#[test]
fn a_commit_withdrawn_is_as_if_never_made() {
    let mut e = engine(KISHA);
    for _ in 0..3 {
        e.commit("きしゃ", "記者");
    }
    e.commit("きしゃ", "貴社");
    assert_eq!(surfaces(&e, "きしゃ")[0], "貴社");
    e.withdraw("きしゃ", "貴社");
    assert_eq!(surfaces(&e, "きしゃ"), ["記者", "汽車", "貴社"]);
}

#[test]
fn a_pick_withdrawn_no_longer_counts() {
    let mut e = engine(KISHA);
    for _ in 0..3 {
        e.commit("きしゃ", "貴社");
        e.move_focus();
    }
    assert_eq!(surfaces(&e, "きしゃ")[0], "貴社");
    e.withdraw("きしゃ", "貴社");
    assert_eq!(surfaces(&e, "きしゃ"), ["記者", "汽車", "貴社"]);
}

#[test]
fn erased_text_is_no_longer_the_context() {
    let mut e = engine(KISHA);
    e.set_model(Some(model(16, &[("a\u{1f}の\u{1f}汽車", 5.0)])));
    e.type_text("鉄道の");
    e.erase("の");
    assert_eq!(surfaces(&e, "きしゃ")[0], "記者");
    e.type_text("の");
    assert_eq!(surfaces(&e, "きしゃ")[0], "汽車");
}

/// Tells the engine the application holds `text` before the caret.
fn before_caret(e: &mut Engine, text: Option<&str>) {
    let text = text.map(str::to_owned);
    e.set_text_before_caret(Some(Rc::new(move || text.clone())));
}

#[test]
fn the_text_the_application_holds_before_the_caret_is_the_context() {
    let mut e = engine(KISHA);
    e.set_model(Some(model(16, &[("a\u{1f}の\u{1f}汽車", 5.0)])));
    before_caret(&mut e, Some("鉄道の"));
    assert_eq!(surfaces(&e, "きしゃ")[0], "汽車");
}

#[test]
fn the_committed_text_is_the_context_when_the_application_tells_none() {
    let mut e = engine(KISHA);
    e.set_model(Some(model(16, &[("a\u{1f}の\u{1f}汽車", 5.0)])));
    e.type_text("鉄道の");
    before_caret(&mut e, None);
    assert_eq!(surfaces(&e, "きしゃ")[0], "汽車");
}

#[test]
fn the_application_s_text_counts_over_the_committed_text_even_when_empty() {
    let mut e = engine(KISHA);
    e.set_model(Some(model(16, &[("a\u{1f}の\u{1f}汽車", 5.0)])));
    e.type_text("鉄道の");
    before_caret(&mut e, Some(""));
    assert_eq!(surfaces(&e, "きしゃ")[0], "記者");
}

#[test]
fn the_text_before_the_caret_is_read_once_until_it_is_offered_again() {
    let mut e = engine(KISHA);
    e.set_model(Some(model(16, &[])));
    let reads = Rc::new(Cell::new(0));
    let reader: Rc<dyn Fn() -> Option<String>> = Rc::new({
        let reads = reads.clone();
        move || {
            reads.set(reads.get() + 1);
            Some("鉄道の".to_owned())
        }
    });
    e.set_text_before_caret(Some(reader.clone()));
    surfaces(&e, "きしゃ");
    surfaces(&e, "きしゃ");
    assert_eq!(reads.get(), 1);
    e.set_text_before_caret(Some(reader));
    surfaces(&e, "きしゃ");
    assert_eq!(reads.get(), 2);
}

#[test]
fn the_text_before_the_caret_is_not_read_while_nothing_ranks_by_it() {
    let mut e = engine(KISHA);
    let reads = Rc::new(Cell::new(0));
    e.set_text_before_caret(Some(Rc::new({
        let reads = reads.clone();
        move || {
            reads.set(reads.get() + 1);
            None
        }
    })));
    surfaces(&e, "きしゃ");
    assert_eq!(reads.get(), 0, "without a model, no context is looked at");
}

#[test]
fn an_engine_opened_again_without_a_model_ranks_by_the_rules() {
    let mut old = engine(KISHA);
    old.set_model(Some(model(16, &[("s\u{1f}貴社", 2.0)])));
    let mut new = engine(KISHA);
    new.take_over(old);
    assert_eq!(surfaces(&new, "きしゃ"), ["記者", "汽車", "貴社"]);
}

#[test]
fn a_model_turned_off_ranks_by_the_rules_until_toggled_on() {
    let mut e = engine(KISHA);
    e.set_model(Some(model(16, &[("s\u{1f}貴社", 2.0)])));
    e.set_model_enabled(false);
    assert_eq!(surfaces(&e, "きしゃ"), ["記者", "汽車", "貴社"]);
    assert_eq!(e.ranks_by_model(), Some(false));
    e.toggle_model();
    assert_eq!(surfaces(&e, "きしゃ")[0], "貴社");
    assert_eq!(e.ranks_by_model(), Some(true));
    e.toggle_model();
    assert_eq!(surfaces(&e, "きしゃ")[0], "記者");
}

#[test]
fn a_key_only_tried_leaves_the_model_as_it_was() {
    let mut e = engine(KISHA);
    e.set_model(Some(model(16, &[("s\u{1f}貴社", 2.0)])));
    e.without_functions(|| e.toggle_model());
    assert_eq!(e.ranks_by_model(), Some(true));
}

#[test]
fn without_a_model_nothing_is_ranked_by_one_whether_on_or_off() {
    let mut e = engine(KISHA);
    assert_eq!(e.ranks_by_model(), Some(false));
    e.toggle_model();
    assert_eq!(e.ranks_by_model(), Some(false));
    e.set_model(Some(model(16, &[])));
    assert_eq!(e.ranks_by_model(), Some(false), "toggled off before");
}

#[test]
fn an_engine_opened_again_keeps_the_model_toggled_off() {
    let old = engine(KISHA);
    old.toggle_model();
    let mut new = engine(KISHA);
    new.set_model(Some(model(16, &[("s\u{1f}貴社", 2.0)])));
    new.take_over(old);
    assert_eq!(surfaces(&new, "きしゃ")[0], "記者");
}

#[test]
fn engines_rank_with_one_model_they_share() {
    let shared = model(16, &[("s\u{1f}貴社", 2.0)]);
    let mut first = engine(KISHA);
    let mut second = engine(KISHA);
    first.set_model(Some(shared.clone()));
    second.set_model(Some(shared));
    assert_eq!(surfaces(&first, "きしゃ")[0], "貴社");
    assert_eq!(surfaces(&second, "きしゃ")[0], "貴社");
}
