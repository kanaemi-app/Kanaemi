//! A context-only residual paired with one immutable base ranking model.
use crate::{CONTEXT_CHARS, CandidateFacts, ModelError, RankingInput, RankingModel};
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// The format version this engine writes.
pub const CONTEXT_MODEL_FORMAT_VERSION: u32 = 3;
/// The format versions this engine reads: a format-2 file, which carries no
/// history scale, is read with a scale of 1.
pub const CONTEXT_MODEL_FORMAT_VERSIONS: std::ops::RangeInclusive<u32> = 2..=3;
const MAGIC: &[u8; 8] = b"KANAEMIC";
/// The header of a format-2 file; a format-3 header has the history scale
/// after it.
const HEADER_V2: usize = 32;
const HEADER: usize = 40;
const BITS: std::ops::RangeInclusive<u8> = 10..=22;
const MAX_LEN: u64 = HEADER as u64 + (4 << *BITS.end());
/// The history scale of a residual that says none: the base model's weights
/// as they are.
const FULL_HISTORY: f32 = 1.0;
/// Joins a feature's name and values; no context or surface holds it.
const SEPARATOR: &str = "\u{1f}";
/// The names of the features of the last 1, 2, … characters of the context:
/// as many tails as names.
const TAIL_NAMES: [&str; 6] = ["s1", "s2", "s3", "s4", "s5", "s6"];
/// The longest tail of the context a feature names whole.
const TAIL_CHARS: usize = TAIL_NAMES.len();
/// How much of the kana run that ends the context a feature names: the
/// particles and endings nearest the reading.
const RUN_CHARS: usize = 4;
/// How many distinct words and kanji of the context the bag holds, nearest
/// first.
const BAG_ITEMS: usize = 32;
/// How many distinct kanji of a candidate are paired with the context.
const CANDIDATE_KANJI: usize = 4;

/// The script a character is read as, which bounds the words the context is
/// cut into without a lexicon.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Script {
    Kanji,
    Katakana,
    Hiragana,
    Alphanumeric,
    Other,
}

fn script(c: char) -> Script {
    match c {
        '\u{4E00}'..='\u{9FFF}'
        | '\u{3400}'..='\u{4DBF}'
        | '\u{20000}'..='\u{2FA1F}'
        | '\u{F900}'..='\u{FAFF}'
        | '々' => Script::Kanji,
        '\u{30A1}'..='\u{30FA}' | 'ー' => Script::Katakana,
        '\u{3041}'..='\u{309F}' => Script::Hiragana,
        'a'..='z' | 'A'..='Z' | '0'..='9' | 'ａ'..='ｚ' | 'Ａ'..='Ｚ' | '０'..='９' => {
            Script::Alphanumeric
        }
        _ => Script::Other,
    }
}

/// What a conversion's context gives every candidate, cut once for all of
/// them. Every piece is a slice of the input, so a candidate's features are
/// made without copying it.
#[derive(Clone, Debug)]
pub(crate) struct ContextParts<'a> {
    /// What is converted, by which a candidate's recorded surface is known.
    reading: &'a str,
    /// The last `n` characters, for `n` from 1 to [`TAIL_CHARS`], shortest
    /// first; as many as the context has.
    tails: Vec<&'a str>,
    /// The end of the kana run the context ends with, at most [`RUN_CHARS`]:
    /// the particle or ending before the reading. Empty when the context ends
    /// in another script.
    run: &'a str,
    /// The run of one script before `run`, with whitespace between skipped:
    /// the word before the particle. Empty when the context ends in
    /// punctuation, or is kana only.
    word: &'a str,
    /// The pair last committed in the field: its reading and its surface.
    previous: Option<(&'a str, &'a str)>,
    /// Each distinct kanji, katakana word and alphanumeric word of the
    /// context, nearest first, at most [`BAG_ITEMS`].
    bag: Vec<&'a str>,
}

/// The end of `text`, at most `n` characters.
fn tail(text: &str, n: usize) -> &str {
    let length = text.chars().count();
    let start = text
        .char_indices()
        .nth(length.saturating_sub(n))
        .map_or(text.len(), |(i, _)| i);
    &text[start..]
}

/// The run of characters of one script `text` ends with, of the scripts
/// `keep` names; empty when it ends with another.
fn trailing_run(text: &str, keep: impl Fn(Script) -> bool) -> &str {
    let mut chars = text.char_indices().rev().peekable();
    let Some(&(_, last)) = chars.peek() else {
        return "";
    };
    let wanted = script(last);
    if !keep(wanted) {
        return "";
    }
    let mut start = text.len();
    for (i, c) in chars {
        if script(c) != wanted {
            break;
        }
        start = i;
    }
    &text[start..]
}

fn parts<'a>(input: &RankingInput<'a>) -> ContextParts<'a> {
    let context = tail(input.context, CONTEXT_CHARS);
    let tails = (1..=TAIL_CHARS)
        .filter(|&n| context.chars().count() >= n)
        .map(|n| tail(context, n))
        .collect();
    let whole_run = trailing_run(context, |s| s == Script::Hiragana);
    let run = tail(whole_run, RUN_CHARS);
    let before_run = context[..context.len() - whole_run.len()].trim_end();
    let word = trailing_run(before_run, |s| {
        matches!(s, Script::Kanji | Script::Katakana | Script::Alphanumeric)
    });
    let mut bag: Vec<&str> = Vec::new();
    let mut end = context.len();
    while end > 0 && bag.len() < BAG_ITEMS {
        let rest = &context[..end];
        let run = trailing_run(rest, |s| {
            matches!(s, Script::Kanji | Script::Katakana | Script::Alphanumeric)
        });
        if run.is_empty() {
            let last = rest.chars().next_back().expect("rest is not empty");
            end -= last.len_utf8();
            continue;
        }
        end -= run.len();
        if script(run.chars().next().expect("a run has a character")) == Script::Kanji {
            for (i, c) in run.char_indices().rev() {
                let kanji = &run[i..i + c.len_utf8()];
                if bag.len() < BAG_ITEMS && !bag.contains(&kanji) {
                    bag.push(kanji);
                }
            }
        } else if !bag.contains(&run) {
            bag.push(run);
        }
    }
    ContextParts {
        reading: input.reading,
        tails,
        run,
        word,
        previous: input
            .history
            .last()
            .map(|(reading, surface)| (reading.as_str(), surface.as_str())),
        bag,
    }
}

/// The one definition of the residual's features: each goes to `emit` as
/// its name and values, in the order both training and scoring sum them.
/// A feature pairs the context with the whole surface, or with one of its
/// kanji so that a rare surface shares what its kanji learn.
fn each_feature(parts: &ContextParts, surface: &str, mut emit: impl FnMut(&[&str])) {
    for (n, tail) in parts.tails.iter().enumerate() {
        emit(&[TAIL_NAMES[n], tail, surface]);
    }
    if !parts.run.is_empty() {
        emit(&["h", parts.run, surface]);
    }
    if !parts.word.is_empty() {
        emit(&["w", parts.word, surface]);
    }
    if !parts.run.is_empty() && !parts.word.is_empty() {
        emit(&["wh", parts.word, parts.run, surface]);
    }
    if let Some((reading, previous)) = parts.previous {
        emit(&["p", previous, surface]);
        emit(&["pr", reading, surface]);
    }
    for item in &parts.bag {
        emit(&["g", item, surface]);
    }
    let mut kanji: Vec<&str> = Vec::new();
    for (i, c) in surface.char_indices() {
        if script(c) != Script::Kanji || kanji.len() >= CANDIDATE_KANJI {
            continue;
        }
        let k = &surface[i..i + c.len_utf8()];
        if kanji.contains(&k) {
            continue;
        }
        kanji.push(k);
        if !parts.run.is_empty() {
            emit(&["kh", k, parts.run]);
        }
        if !parts.word.is_empty() {
            emit(&["kw", k, parts.word]);
        }
        if let Some((_, previous)) = parts.previous {
            emit(&["kp", k, previous]);
        }
        for item in &parts.bag {
            emit(&["kg", k, item]);
        }
    }
}

fn indices(parts: &ContextParts, surface: &str, bits: u8) -> Vec<usize> {
    indices_among(parts, surface, bits, |_| true)
}

/// The indices of the features whose name `keep` accepts.
fn indices_among(
    parts: &ContextParts,
    surface: &str,
    bits: u8,
    mut keep: impl FnMut(&str) -> bool,
) -> Vec<usize> {
    let mask = (1u64 << bits) - 1;
    let mut out = Vec::new();
    let mut key = Vec::new();
    each_feature(parts, surface, |feature| {
        if !keep(feature[0]) {
            return;
        }
        key.clear();
        for (i, part) in feature.iter().enumerate() {
            if i > 0 {
                key.extend_from_slice(SEPARATOR.as_bytes());
            }
            key.extend_from_slice(part.as_bytes());
        }
        out.push((xxhash_rust::xxh3::xxh3_64(&key) & mask) as usize);
    });
    out
}

/// The same indices the runtime scores, in the order it sums them: what
/// training calls with the input and candidates it gives
/// [`crate::feature_indices`]. A candidate is known by its
/// [recorded](CandidateFacts::recorded) surface, so numeric placeholders
/// share what they learn. Of `input`, the residual reads the context and the
/// last commit of the history.
///
/// # Panics
/// Panics when `bits` is outside 10..=22.
pub fn context_feature_indices(
    input: &RankingInput,
    candidate: &CandidateFacts,
    bits: u8,
) -> Vec<usize> {
    context_feature_indices_among(input, candidate, bits, |_| true)
}

/// Of [`context_feature_indices`], only the features whose name `keep`
/// accepts (`s1`, `h`, `w`, `wh`, `p`, `pr`, `g`, `kh`, `kw`, `kp`, `kg`),
/// for measuring what a family of features is worth. The runtime scores
/// every feature, so a model trained with fewer is not one to ship.
///
/// # Panics
/// Panics when `bits` is outside 10..=22.
pub fn context_feature_indices_among(
    input: &RankingInput,
    candidate: &CandidateFacts,
    bits: u8,
    keep: impl FnMut(&str) -> bool,
) -> Vec<usize> {
    assert!(
        BITS.contains(&bits),
        "the context hash bits are out of range"
    );
    let parts = parts(input);
    indices_among(&parts, candidate.recorded(parts.reading).1, bits, keep)
}

/// A separately trained residual; absent, mismatched or disabled, the base
/// model's ordering is unchanged.
pub struct ContextModel {
    base: u64,
    bits: u8,
    weights: Vec<f32>,
    history_scale: f32,
}
impl ContextModel {
    /// A residual of `weights` for `base`, under which the base's features
    /// of a candidate's own commits in the field count `history_scale` of
    /// their weight, from 0 to 1.
    pub fn from_weights(
        base: &RankingModel,
        bits: u8,
        weights: Vec<f32>,
        history_scale: f32,
    ) -> Result<Self, ModelError> {
        if !BITS.contains(&bits) || weights.len() != 1usize << bits {
            return Err(ModelError::Malformed(
                "the context weights are not 2^bits long",
            ));
        }
        if !weights.iter().all(|w| w.is_finite()) {
            return Err(ModelError::Malformed("a context weight is not finite"));
        }
        Self {
            base: base.fingerprint(),
            bits,
            weights,
            history_scale: FULL_HISTORY,
        }
        .with_history_scale(history_scale)
    }
    /// The same residual under another history scale, for measuring what a
    /// scale is worth with the residual fixed.
    pub fn with_history_scale(mut self, history_scale: f32) -> Result<Self, ModelError> {
        if !(0.0..=1.0).contains(&history_scale) {
            return Err(ModelError::Malformed(
                "the history scale is not between 0 and 1",
            ));
        }
        self.history_scale = history_scale;
        Ok(self)
    }
    /// How much the base model's features of a candidate's own commits in
    /// the field count while this residual is in effect, from 0 to 1.
    pub fn history_scale(&self) -> f32 {
        self.history_scale
    }
    pub fn open(path: impl AsRef<Path>) -> Result<Self, ModelError> {
        let file = File::open(path)?;
        if file.metadata()?.len() > MAX_LEN {
            return Err(ModelError::Malformed("larger than any context model"));
        }
        let mut bytes = Vec::new();
        file.take(MAX_LEN + 1).read_to_end(&mut bytes)?;
        Self::from_bytes(&bytes)
    }
    fn from_bytes(b: &[u8]) -> Result<Self, ModelError> {
        if b.len() < HEADER_V2 || &b[..8] != MAGIC {
            return Err(ModelError::Magic);
        }
        let version = u32::from_le_bytes(b[8..12].try_into().expect("four bytes"));
        if !CONTEXT_MODEL_FORMAT_VERSIONS.contains(&version) {
            return Err(ModelError::Version(version));
        }
        let header = if version == 2 { HEADER_V2 } else { HEADER };
        let bits = b[12];
        if !BITS.contains(&bits) || b[13..16] != [0; 3] || b.len() != header + (4 << bits) {
            return Err(ModelError::Malformed(
                "invalid context model header or length",
            ));
        }
        let history_scale = if version == 2 {
            FULL_HISTORY
        } else {
            if b[36..40] != [0; 4] {
                return Err(ModelError::Malformed("a reserved field is not zero"));
            }
            f32::from_le_bytes(b[32..36].try_into().expect("four bytes"))
        };
        let checksum = u64::from_le_bytes(b[24..32].try_into().expect("eight bytes"));
        if xxhash_rust::xxh3::xxh3_64(&b[header..]) != checksum {
            return Err(ModelError::Checksum);
        }
        let weights: Vec<_> = b[header..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|w| f32::from_le_bytes(*w))
            .collect();
        if !weights.iter().all(|w| w.is_finite()) {
            return Err(ModelError::Malformed("a context weight is not finite"));
        }
        Self {
            base: u64::from_le_bytes(b[16..24].try_into().expect("eight bytes")),
            bits,
            weights,
            history_scale: FULL_HISTORY,
        }
        .with_history_scale(history_scale)
    }
    /// The residual as a file of the format this engine writes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let body: Vec<_> = self.weights.iter().flat_map(|w| w.to_le_bytes()).collect();
        let mut out = MAGIC.to_vec();
        out.extend_from_slice(&CONTEXT_MODEL_FORMAT_VERSION.to_le_bytes());
        out.extend_from_slice(&[self.bits, 0, 0, 0]);
        out.extend_from_slice(&self.base.to_le_bytes());
        out.extend_from_slice(&xxhash_rust::xxh3::xxh3_64(&body).to_le_bytes());
        out.extend_from_slice(&self.history_scale.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend(body);
        out
    }
    pub fn is_for(&self, base: &RankingModel) -> bool {
        self.base == base.fingerprint()
    }
    pub fn score(&self, input: &RankingInput, candidate: &CandidateFacts) -> f32 {
        self.score_prepared(&self.prepare(input), candidate)
    }
    pub(crate) fn prepare<'a>(&self, input: &RankingInput<'a>) -> ContextParts<'a> {
        parts(input)
    }
    pub(crate) fn score_prepared(&self, parts: &ContextParts, candidate: &CandidateFacts) -> f32 {
        indices(parts, candidate.recorded(parts.reading).1, self.bits)
            .iter()
            .map(|&i| self.weights[i])
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Discard;
    use crate::{Engine, Slot, TextDictionary};
    use kanaemi_core::{Converter, Effect};
    use std::sync::Arc;

    fn base(value: f32) -> RankingModel {
        let mut b = b"KANAEMIM".to_vec();
        b.extend_from_slice(&4u32.to_le_bytes());
        b.extend_from_slice(&[10, 0, 0, 0]);
        b.extend_from_slice(&1.0f32.to_le_bytes());
        b.extend_from_slice(&[0; 4]);
        let body: Vec<_> = (0..1024).flat_map(|_| value.to_le_bytes()).collect();
        b.extend_from_slice(&xxhash_rust::xxh3::xxh3_64(&body).to_le_bytes());
        b.extend(body);
        RankingModel::from_bytes(b).unwrap()
    }

    fn input<'a>(context: &'a str, history: &'a [(String, String)]) -> RankingInput<'a> {
        RankingInput {
            reading: "",
            history,
            context,
        }
    }

    fn history(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(r, s)| (r.to_string(), s.to_string()))
            .collect()
    }

    /// The features as `name|value|value`, readable in a failure.
    fn names(input: &RankingInput, surface: &str) -> Vec<String> {
        let mut out = Vec::new();
        each_feature(&parts(input), surface, |f| out.push(f.join("|")));
        out
    }

    fn residual(base: &RankingModel, input: &RankingInput, surface: &str) -> ContextModel {
        let mut weights = vec![0.0; 1024];
        for i in context_feature_indices(input, &CandidateFacts::plain(surface.to_owned()), 10) {
            weights[i] += 1.0;
        }
        ContextModel::from_weights(base, 10, weights, 1.0).unwrap()
    }

    #[test]
    fn the_word_before_the_particle_and_the_last_commit_are_features_of_the_surface_and_its_kanji()
    {
        let history = history(&[("きしゃ", "汽車"), ("じこ", "事故")]);
        let got = names(&input("昨日、事故に", &history), "遭う");
        for expected in [
            "s1|に|遭う",
            "s2|故に|遭う",
            "s6|昨日、事故に|遭う",
            "h|に|遭う",
            "w|事故|遭う",
            "wh|事故|に|遭う",
            "p|事故|遭う",
            "pr|じこ|遭う",
            "g|故|遭う",
            "g|事|遭う",
            "g|日|遭う",
            "kh|遭|に",
            "kw|遭|事故",
            "kp|遭|事故",
            "kg|遭|故",
            "kg|遭|昨",
        ] {
            assert!(got.contains(&expected.to_owned()), "{expected} in {got:?}");
        }
        assert!(
            !got.iter().any(|f| f.contains("、") && !f.starts_with("s")),
            "punctuation is in no bag or word: {got:?}"
        );
        assert_eq!(
            got.len(),
            got.iter().collect::<std::collections::HashSet<_>>().len()
        );
        let kana = names(&input("昨日、事故に", &history), "あう");
        assert!(
            kana.iter().all(|f| !f.starts_with('k')),
            "a surface without kanji has no kanji features: {kana:?}"
        );
    }

    #[test]
    fn a_surface_pairs_each_of_its_kanji_once_and_at_most_four() {
        let got = names(&input("人に", &[]), "人々人");
        assert_eq!(
            got.iter().filter(|f| f.starts_with("kh|")).count(),
            2,
            "人 and 々 once each: {got:?}"
        );
        let got = names(&input("人に", &[]), "東京都千代田区");
        assert_eq!(got.iter().filter(|f| f.starts_with("kh|")).count(), 4);
    }

    #[test]
    fn the_run_is_the_end_of_the_kana_and_the_word_is_the_run_of_one_script_before_it() {
        let word_and_run = |context: &str| {
            let p = parts(&input(context, &[]));
            (p.word.to_owned(), p.run.to_owned())
        };
        assert_eq!(word_and_run("計算が"), ("計算".into(), "が".into()));
        assert_eq!(
            word_and_run("データベースに"),
            ("データベース".into(), "に".into())
        );
        assert_eq!(word_and_run("Python で"), ("Python".into(), "で".into()));
        assert_eq!(word_and_run("3"), ("3".into(), "".into()));
        assert_eq!(word_and_run("東京"), ("東京".into(), "".into()));
        assert_eq!(word_and_run("東京。"), ("".into(), "".into()));
        assert_eq!(
            word_and_run("ということについて"),
            ("".into(), "について".into())
        );
        assert_eq!(word_and_run("漢字カナ"), ("カナ".into(), "".into()));
        assert_eq!(word_and_run(""), ("".into(), "".into()));
    }

    #[test]
    fn the_bag_holds_each_kanji_and_each_katakana_or_latin_word_once_nearest_first() {
        let p = parts(&input(
            "Rust のサーバーが落ちた。サーバーの日本語の日は",
            &[],
        ));
        assert_eq!(
            p.bag,
            ["日", "語", "本", "サーバー", "落", "Rust"],
            "nearest first, nothing twice, no kana or punctuation"
        );
        let many: String = (0..40)
            .map(|i| char::from_u32(0x4E00 + i).unwrap())
            .collect();
        let p = parts(&input(&many, &[]));
        assert_eq!(p.bag.len(), BAG_ITEMS);
        assert_eq!(p.bag[0], &many[many.len() - 3..]);
    }

    #[test]
    fn only_the_last_context_chars_are_read() {
        let far: String = "遠".repeat(10);
        let near: String = "近".repeat(CONTEXT_CHARS - 1) + "に";
        let whole = format!("{far}{near}");
        assert_eq!(
            names(&input(&whole, &[]), "会う"),
            names(&input(&near, &[]), "会う")
        );
        assert!(
            names(&input(&whole, &[]), "会う")
                .iter()
                .all(|f| !f.contains('遠'))
        );
    }

    #[test]
    fn without_context_or_a_commit_there_are_no_features() {
        assert!(names(&input("", &[]), "会う").is_empty());
        let history = history(&[("じこ", "事故")]);
        assert_eq!(
            names(&input("", &history), "会う"),
            ["p|事故|会う", "pr|じこ|会う", "kp|会|事故"]
        );
    }

    #[test]
    fn the_indices_are_those_of_the_features_in_their_order_and_within_the_bits() {
        let history = history(&[("じこ", "事故")]);
        let input = input("昨日、事故に", &history);
        let candidate = CandidateFacts::plain("遭う".into());
        for bits in [10, 16, 22] {
            let expected: Vec<usize> = names(&input, "遭う")
                .iter()
                .map(|f| {
                    let bytes = f.replace('|', SEPARATOR);
                    (xxhash_rust::xxh3::xxh3_64(bytes.as_bytes()) & ((1 << bits) - 1)) as usize
                })
                .collect();
            assert_eq!(context_feature_indices(&input, &candidate, bits), expected);
        }
        // Pinned: training and running must agree on every index.
        assert_eq!(
            context_feature_indices(&input, &candidate, 16)[0],
            (xxhash_rust::xxh3::xxh3_64("s1\u{1f}に\u{1f}遭う".as_bytes()) & 0xffff) as usize
        );
    }

    #[test]
    fn a_family_of_features_can_be_measured_alone_and_all_of_them_are_the_whole() {
        let history = history(&[("じこ", "事故")]);
        let input = input("昨日、事故に", &history);
        let candidate = CandidateFacts::plain("遭う".into());
        let all = context_feature_indices(&input, &candidate, 16);
        assert_eq!(
            context_feature_indices_among(&input, &candidate, 16, |_| true),
            all
        );
        let bag: Vec<usize> = names(&input, "遭う")
            .iter()
            .filter(|f| f.starts_with("g|"))
            .map(|f| {
                (xxhash_rust::xxh3::xxh3_64(f.replace('|', SEPARATOR).as_bytes()) & 0xffff) as usize
            })
            .collect();
        assert!(!bag.is_empty() && bag.len() < all.len());
        assert_eq!(
            context_feature_indices_among(&input, &candidate, 16, |name| name == "g"),
            bag
        );
    }

    #[test]
    fn a_filled_candidate_is_known_by_the_item_it_was_filled_from() {
        let input = RankingInput {
            reading: "3こ",
            history: &[],
            context: "りんごを",
        };
        let filled = CandidateFacts {
            surface: "3個".into(),
            dictionary: 0,
            cost: 0,
            built: false,
            template: Some(("{}こ".into(), "{}個".into())),
        };
        let item = CandidateFacts::plain("{}個".into());
        assert_eq!(
            context_feature_indices(&input, &filled, 16),
            context_feature_indices(&input, &item, 16)
        );
        assert_ne!(
            context_feature_indices(&input, &filled, 16),
            context_feature_indices(&input, &CandidateFacts::plain("3個".into()), 16)
        );
    }

    #[test]
    fn the_context_and_the_last_commit_change_the_order_but_another_base_and_a_toggle_do_not() {
        let base = Arc::new(base(0.0));
        let typed = history(&[]);
        let model = Arc::new(residual(
            &base,
            &input("税の話。今日も期限までにきちんと", &typed),
            "納め",
        ));
        let dictionary = TextDictionary::parse("おさめ\t収め\t\t0\nおさめ\t納め\t\t0").0;
        let mut engine = Engine::new(
            [Slot::Dictionary(Box::new(dictionary))],
            TextDictionary::default(),
            Discard,
        );
        engine.set_model(Some(base.clone()));
        engine.set_context_model(Some(model));
        assert_eq!(engine.convert("おさめ", None)[0].surface, "収め");
        engine.learn(&Effect::Typed("税の話。今日も期限までにきちんと".into()));
        assert_eq!(engine.convert("おさめ", None)[0].surface, "納め");
        engine.set_model_enabled(false);
        assert_eq!(engine.convert("おさめ", None)[0].surface, "収め");
        engine.set_model_enabled(true);
        engine.set_model(Some(Arc::new(self::base(0.25))));
        assert_eq!(engine.convert("おさめ", None)[0].surface, "収め");

        let committed = history(&[("ぜいきん", "税金")]);
        let model = Arc::new(residual(&base, &input("", &committed), "納め"));
        let dictionary =
            TextDictionary::parse("おさめ\t収め\t\t0\nおさめ\t納め\t\t0\nぜいきん\t税金\t\t0").0;
        let mut engine = Engine::new(
            [Slot::Dictionary(Box::new(dictionary))],
            TextDictionary::default(),
            Discard,
        );
        engine.set_model(Some(base.clone()));
        engine.set_context_model(Some(model));
        assert_eq!(engine.convert("おさめ", None)[0].surface, "収め");
        engine.learn(&Effect::Committed {
            reading: "ぜいきん".into(),
            okurigana: None,
            surface: "税金".into(),
        });
        assert_eq!(engine.convert("おさめ", None)[0].surface, "納め");
    }

    #[test]
    fn the_file_preserves_the_base_identity_and_rejects_damage_and_the_earlier_format() {
        let base = base(0.0);
        let model = residual(&base, &input("税", &[]), "納め");
        let bytes = model.to_bytes();
        assert_eq!(bytes.len(), HEADER + 4096);
        let read = ContextModel::from_bytes(&bytes).unwrap();
        assert!(read.is_for(&base));
        assert!(!read.is_for(&self::base(0.25)));
        let candidate = CandidateFacts::plain("納め".into());
        assert_eq!(
            read.score(&input("税", &[]), &candidate),
            model.score(&input("税", &[]), &candidate)
        );
        let mut damaged = bytes.clone();
        damaged[HEADER] ^= 1;
        assert!(matches!(
            ContextModel::from_bytes(&damaged),
            Err(ModelError::Checksum)
        ));
        for at in [13, 36, 39] {
            let mut reserved = bytes.clone();
            reserved[at] = 1;
            assert!(ContextModel::from_bytes(&reserved).is_err(), "byte {at}");
        }
        let mut earlier = bytes.clone();
        earlier[8..12].copy_from_slice(&1u32.to_le_bytes());
        assert!(matches!(
            ContextModel::from_bytes(&earlier),
            Err(ModelError::Version(1))
        ));
        let mut later = bytes.clone();
        later[8..12].copy_from_slice(&4u32.to_le_bytes());
        assert!(matches!(
            ContextModel::from_bytes(&later),
            Err(ModelError::Version(4))
        ));
        assert!(ContextModel::from_bytes(&bytes[..bytes.len() - 1]).is_err());
        assert!(ContextModel::from_weights(&base, 9, vec![0.0; 512], 1.0).is_err());
        assert!(ContextModel::from_weights(&base, 10, vec![f32::NAN; 1024], 1.0).is_err());
    }

    #[test]
    fn the_history_scale_is_kept_by_the_file_and_must_be_between_zero_and_one() {
        let base = base(0.0);
        let scaled = |scale| ContextModel::from_weights(&base, 10, vec![0.5; 1024], scale);
        for scale in [0.0, 0.25, 0.75, 1.0] {
            let model = scaled(scale).unwrap();
            assert_eq!(model.history_scale(), scale);
            let read = ContextModel::from_bytes(&model.to_bytes()).unwrap();
            assert_eq!(read.history_scale(), scale);
            assert_eq!(read.with_history_scale(0.5).unwrap().history_scale(), 0.5);
        }
        for bad in [-0.1, 1.1, f32::NAN, f32::INFINITY] {
            assert!(scaled(bad).is_err(), "{bad}");
            assert!(scaled(1.0).unwrap().with_history_scale(bad).is_err());
            let mut bytes = scaled(1.0).unwrap().to_bytes();
            bytes[32..36].copy_from_slice(&bad.to_le_bytes());
            assert!(ContextModel::from_bytes(&bytes).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_settings_history_scale_counts_over_a_file_of_either_format() {
        let mut b = b"KANAEMIM".to_vec();
        b.extend_from_slice(&4u32.to_le_bytes());
        b.extend_from_slice(&[16, 0, 0, 0]);
        b.extend_from_slice(&1.0f32.to_le_bytes());
        b.extend_from_slice(&[0; 4]);
        let mut weights = vec![0.0f32; 1 << 16];
        for (feature, weight) in [("hl\u{1f}1", 5.0), ("s\u{1f}汽車", 1.0)] {
            weights[crate::ranking::feature_index(feature, 16)] = weight;
        }
        let body: Vec<u8> = weights.iter().flat_map(|w| w.to_le_bytes()).collect();
        b.extend_from_slice(&xxhash_rust::xxh3::xxh3_64(&body).to_le_bytes());
        b.extend(body);
        let base = Arc::new(RankingModel::from_bytes(b).unwrap());

        let body: Vec<u8> = (0..1024).flat_map(|_| 0.0f32.to_le_bytes()).collect();
        let mut format_2 = MAGIC.to_vec();
        format_2.extend_from_slice(&2u32.to_le_bytes());
        format_2.extend_from_slice(&[10, 0, 0, 0]);
        format_2.extend_from_slice(&base.fingerprint().to_le_bytes());
        format_2.extend_from_slice(&xxhash_rust::xxh3::xxh3_64(&body).to_le_bytes());
        format_2.extend_from_slice(&body);
        let format_2 = Arc::new(ContextModel::from_bytes(&format_2).unwrap());
        let format_3 =
            Arc::new(ContextModel::from_weights(&base, 10, vec![0.0; 1024], 0.0).unwrap());

        let dictionary = TextDictionary::parse("きしゃ\t記者\t\t0\nきしゃ\t汽車\t\t0").0;
        let mut engine = Engine::new(
            [Slot::Dictionary(Box::new(dictionary))],
            TextDictionary::default(),
            Discard,
        );
        engine.set_model(Some(base));
        engine.learn(&Effect::Committed {
            reading: "きしゃ".into(),
            okurigana: None,
            surface: "記者".into(),
        });
        let first = |engine: &Engine| engine.convert("きしゃ", None)[0].surface.clone();
        let tuned = |scale| crate::RankingTuning {
            history_scale: scale,
            context_strength: 1.0,
        };
        for (residual, as_the_file_says) in [(format_2, "記者"), (format_3, "汽車")] {
            engine.set_context_model(Some(residual));
            engine.set_tuning(tuned(None));
            assert_eq!(first(&engine), as_the_file_says);
            engine.set_tuning(tuned(Some(0.0)));
            assert_eq!(first(&engine), "汽車");
            engine.set_tuning(tuned(Some(1.0)));
            assert_eq!(first(&engine), "記者");
        }
    }

    #[test]
    fn a_format_2_file_is_read_with_the_whole_history_counting() {
        let base = base(0.0);
        let body: Vec<u8> = (0..1024).flat_map(|_| 0.5f32.to_le_bytes()).collect();
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&[10, 0, 0, 0]);
        bytes.extend_from_slice(&base.fingerprint().to_le_bytes());
        bytes.extend_from_slice(&xxhash_rust::xxh3::xxh3_64(&body).to_le_bytes());
        bytes.extend_from_slice(&body);
        assert_eq!(bytes.len(), HEADER_V2 + 4096);
        let read = ContextModel::from_bytes(&bytes).unwrap();
        assert!(read.is_for(&base));
        assert_eq!(read.history_scale(), 1.0);
        let candidate = CandidateFacts::plain("納め".into());
        assert_eq!(
            read.score(&input("税", &[]), &candidate),
            0.5 * names(&input("税", &[]), "納め").len() as f32
        );
        let mut longer = bytes.clone();
        longer.extend_from_slice(&[0; 8]);
        assert!(ContextModel::from_bytes(&longer).is_err());
        let mut damaged = bytes.clone();
        damaged[HEADER_V2] ^= 1;
        assert!(matches!(
            ContextModel::from_bytes(&damaged),
            Err(ModelError::Checksum)
        ));
        assert_eq!(
            ContextModel::from_bytes(&read.to_bytes())
                .unwrap()
                .history_scale(),
            1.0,
            "written again, it is of the current format"
        );
    }
}
