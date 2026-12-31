use std::cell::{Cell, OnceCell, RefCell};
use std::cmp::Reverse;
use std::rc::Rc;
use std::sync::Arc;

use kanaemi_core::{Candidate, Converter, Effect};

use crate::dictionary::okuri_lookup_by_head;
use crate::explain::Trace;
use crate::numeric::{Numbers, takes_kana};
use crate::placeholder::{Functions, OPEN, fill, fill_all};
use crate::registration::placeholder_registration;
use crate::{
    CONTEXT_CHARS, CandidateFacts, ConjugationTable, ContextModel, ContextSource, Dictionary,
    DropReason, Explained, Explanation, HISTORY_LEN, ItemLine, LineSink, LookupKey,
    MAX_SUFFIX_KANA, OkuriHead, OriginItem, RankingInput, RankingModel, RuleGroup, Score,
    Selections, TextDictionary, UserCustom, WriteError, nfc, okuri_row,
};

/// On a frequency scale (100 per factor of e) this ranks a built form after
/// listed words about 150 times rarer: a dictionary lists the forms it sees
/// often, so a smaller value lets rare built forms win, and a larger one
/// changes almost nothing.
const CONJUGATED_COST: u32 = 500;

/// How many readings a reading is completed with at most.
const MAX_COMPLETIONS: usize = 100;

/// How many readings going on from the one typed are looked at in each
/// dictionary, in its order: a short reading starts tens of thousands in a
/// large dictionary, too many to look up while a key waits.
const COMPLETIONS_LOOKED_AT: usize = 5000;

/// One place in the ordered dictionary list.
pub enum Slot {
    UserCustom,
    Dictionary(Box<dyn Dictionary>),
    /// A dictionary whose candidates carry its name as their source.
    Named(String, Box<dyn Dictionary>),
}

impl Slot {
    fn dictionary<'a>(&'a self, user: &'a TextDictionary) -> &'a dyn Dictionary {
        match self {
            Slot::UserCustom => user,
            Slot::Dictionary(d) | Slot::Named(_, d) => d.as_ref(),
        }
    }
}

/// What the engine knows of the field with the focus. It ends when the focus
/// moves.
#[derive(Default)]
struct FieldSession {
    /// Oldest first, at most [`HISTORY_LEN`].
    history: Vec<(String, String)>,
    /// The end of the text committed to the field.
    context: String,
}

impl FieldSession {
    fn commit(&mut self, reading: String, surface: String) {
        self.history.push((reading, surface));
        if self.history.len() > HISTORY_LEN {
            self.history.remove(0);
        }
    }

    /// Drops the last commit of the pair, as never made.
    fn withdraw(&mut self, reading: &str, surface: &str) {
        if let Some(at) = self
            .history
            .iter()
            .rposition(|(r, s)| r == reading && s == surface)
        {
            self.history.remove(at);
        }
    }

    /// Takes `text` off the end of the context; a context that does not end
    /// with it is no longer known, and starts over.
    fn erase(&mut self, text: &str) {
        match self.context.strip_suffix(text) {
            Some(rest) => self.context.truncate(rest.len()),
            None => self.context.clear(),
        }
    }

    fn type_text(&mut self, text: &str) {
        self.context.push_str(text);
        keep_tail(&mut self.context);
    }

    /// The surface last committed for `reading`.
    fn last(&self, reading: &str) -> Option<&str> {
        self.history
            .iter()
            .rev()
            .find(|(r, _)| r == reading)
            .map(|(_, s)| s.as_str())
    }
}

/// Keeps the last [`CONTEXT_CHARS`] characters of `text`.
fn keep_tail(text: &mut String) {
    let excess = text.chars().count().saturating_sub(CONTEXT_CHARS);
    if let Some((at, _)) = text.char_indices().nth(excess) {
        text.drain(..at);
    }
}

/// Reads the text the application holds before the caret: `None` when it
/// cannot tell.
pub type TextBeforeCaret = Rc<dyn Fn() -> Option<String>>;

/// What the user puts over the models' own weighing of the field's commits
/// and of the context, from the settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RankingTuning {
    /// How much the base model's features of a candidate's own commits in
    /// the field count, from 0 to 1, over what the residual in effect says;
    /// `None` leaves it to the residual, and to 1 without one.
    pub history_scale: Option<f32>,
    /// What the residual's score is multiplied by, 0 or more; 1 leaves it as
    /// trained.
    pub context_strength: f32,
}

impl Default for RankingTuning {
    fn default() -> Self {
        Self {
            history_scale: None,
            context_strength: 1.0,
        }
    }
}

pub struct Engine {
    slots: Vec<Slot>,
    user: UserCustom,
    /// What candidates from the user custom dictionary carry as their source.
    user_name: Option<String>,
    field: FieldSession,
    model: Option<Arc<RankingModel>>,
    context_model: Option<Arc<ContextModel>>,
    tuning: RankingTuning,
    /// Whether `model` ranks: off, the rules rank as without one. A cell,
    /// as the core toggles it through the converter it holds.
    model_enabled: Cell<bool>,
    selections: Selections,
    /// Whether `selections` changed since it was last handed over.
    selections_changed: bool,
    functions: Option<Rc<dyn Functions>>,
    /// Set while a key is only tried, so the user's functions, which may
    /// count their calls, run once for each key.
    without_functions: Cell<bool>,
    /// The last conversion without okurigana, so a candidate is recorded by
    /// the item it was filled from even when its function gives another
    /// text each time.
    last: RefCell<Option<(String, Vec<CandidateFacts>)>>,
    /// The last commit as the core reported it, and the pair it was recorded
    /// as, so undoing it withdraws that pair whatever was converted since.
    committed: Option<((String, String), (String, String))>,
    before_caret: Option<TextBeforeCaret>,
    /// What `before_caret` gave, read when a conversion first ranks by it
    /// and kept until the host offers the text again: a conversion asks
    /// for candidates more than once, and reading asks the application.
    read_before_caret: OnceCell<Option<String>>,
}

/// A candidate as it is gathered: what ranking knows of it.
struct Found {
    facts: CandidateFacts,
    /// Split where the user marked the okurigana: made from an okurigana
    /// word, or from a conjugating stem reaching the mark.
    okuri: bool,
    /// Its place among the candidates its item's functions filled, in the
    /// order they gave their values; 0 for any other.
    value: usize,
}

impl Found {
    /// Whether another way of making the same surface, `kana_filled` or not,
    /// takes over its cost and item. A split at the mark outranks a word of
    /// the whole reading at any cost: that word's cost is for typing the
    /// reading unmarked. Any other item outranks one filled from a kana
    /// number at any cost: such a candidate goes after the others, and a
    /// surface something else makes is not one only a kana number makes.
    fn yields_to(&self, cost: u32, okuri: bool, kana_filled: bool) -> bool {
        (okuri, !kana_filled, Reverse(cost))
            > (self.okuri, !self.kana_filled(), Reverse(self.facts.cost))
    }

    /// Whether it was filled from an item whose reading takes a kana number.
    fn kana_filled(&self) -> bool {
        kana_filled(self.facts.template.as_ref())
    }
}

fn kana_filled(template: Option<&(String, String)>) -> bool {
    template.is_some_and(|(reading, _)| takes_kana(reading))
}

impl Engine {
    /// The user custom dictionary goes first when `slots` does not place it.
    pub fn new(
        slots: impl IntoIterator<Item = Slot>,
        user: TextDictionary,
        sink: impl LineSink + 'static,
    ) -> Self {
        let mut slots: Vec<Slot> = slots.into_iter().collect();
        if !slots.iter().any(|s| matches!(s, Slot::UserCustom)) {
            slots.insert(0, Slot::UserCustom);
        }
        Self {
            slots,
            user: UserCustom::new(user, Box::new(sink)),
            user_name: None,
            field: FieldSession::default(),
            model: None,
            context_model: None,
            tuning: RankingTuning::default(),
            model_enabled: Cell::new(true),
            selections: Selections::default(),
            selections_changed: false,
            functions: None,
            without_functions: Cell::new(false),
            last: RefCell::new(None),
            committed: None,
            before_caret: None,
            read_before_caret: OnceCell::new(),
        }
    }

    /// Ranks against the text the application holds before the caret, as
    /// `read` gives it, from now on; against what the IME committed to the
    /// field when it gives none. It is read once at most, when a conversion
    /// first ranks by it, until the text is offered again: the host offers
    /// it with each event, so a conversion sees the text as it was when the
    /// key came.
    pub fn set_text_before_caret(&mut self, read: Option<TextBeforeCaret>) {
        self.before_caret = read;
        self.read_before_caret = OnceCell::new();
    }

    /// The text ranked against, and where it comes from.
    fn context(&self) -> (&str, ContextSource) {
        let read = self.read_before_caret.get_or_init(|| {
            let mut text = nfc(&self.before_caret.as_ref()?()?);
            keep_tail(&mut text);
            Some(text)
        });
        match read {
            Some(text) => (text, ContextSource::Application),
            None => (&self.field.context, ContextSource::Committed),
        }
    }

    fn input<'a>(&'a self, reading: &'a str) -> RankingInput<'a> {
        RankingInput {
            reading,
            history: &self.field.history,
            context: self.context().0,
        }
    }

    /// Uses a residual only with the base model it was trained against.
    pub fn set_context_model(&mut self, model: Option<Arc<ContextModel>>) {
        self.context_model = model;
    }

    /// Weighs the field's commits and the residual as the user's settings
    /// say from now on.
    pub fn set_tuning(&mut self, tuning: RankingTuning) {
        self.tuning = tuning;
    }

    /// Ranks with `model` from now on; without one, by the rules alone. The
    /// engines of one process may share it.
    pub fn set_model(&mut self, model: Option<Arc<RankingModel>>) {
        self.model = model;
    }

    /// Ranks with the model, when there is one, only while `enabled`; until
    /// [`Converter::toggle_model`] switches it.
    pub fn set_model_enabled(&mut self, enabled: bool) {
        self.model_enabled.set(enabled);
    }

    /// The model to rank with now.
    fn ranking_model(&self) -> Option<&RankingModel> {
        self.model.as_deref().filter(|_| self.model_enabled.get())
    }

    /// The residual in effect: the one set, while the model to rank with now
    /// is the base it was trained against.
    fn residual(&self) -> Option<&ContextModel> {
        let model = self.ranking_model()?;
        self.context_model.as_deref().filter(|m| m.is_for(model))
    }

    /// How much the base model's features of a candidate's own commits in
    /// this field count now: as the settings say, else as the residual in
    /// effect says, else all of it.
    fn history_scale(&self) -> f32 {
        self.tuning
            .history_scale
            .unwrap_or_else(|| self.residual().map_or(1.0, ContextModel::history_scale))
    }

    /// Fills placeholders with `functions` from now on, before the built-in
    /// ones. The engines of one process may share them.
    pub fn set_functions(&mut self, functions: Option<Rc<dyn Functions>>) {
        self.functions = functions;
        self.last.replace(None);
    }

    /// Runs `run` with only the built-in functions filling placeholders,
    /// keeping no conversion for recording and the ranking model as it is,
    /// as for a key that is only tried.
    pub fn without_functions<T>(&self, run: impl FnOnce() -> T) -> T {
        let before = self.without_functions.replace(true);
        let result = run();
        self.without_functions.set(before);
        result
    }

    /// Keeps `facts` of a word registered for `reading` as converted, before
    /// what was converted for it, so its commit is recorded as registered
    /// without running the functions again.
    fn remember(&self, reading: &str, facts: CandidateFacts) {
        if self.without_functions.get() {
            return;
        }
        let mut last = self.last.borrow_mut();
        match last.as_mut() {
            Some((converted, all)) if converted == reading => all.insert(0, facts),
            _ => *last = Some((reading.to_owned(), vec![facts])),
        }
    }

    /// The user's functions, unless a key is only tried.
    fn user_functions(&self) -> Option<&dyn Functions> {
        self.functions
            .as_deref()
            .filter(|_| !self.without_functions.get())
    }

    /// Every candidate with what the ranking model knows of it, in no order:
    /// what training ranks.
    pub fn candidate_facts(
        &self,
        reading: impl AsRef<str>,
        okurigana: Option<&str>,
    ) -> Vec<CandidateFacts> {
        let okurigana = okurigana.map(nfc);
        self.found(&nfc(reading.as_ref()), okurigana.as_deref(), None)
            .into_iter()
            .map(|f| f.facts)
            .collect()
    }

    /// How converting `reading` in this field now gathers and orders its
    /// candidates. The conversion a commit is recorded by stays the one
    /// converted last.
    pub fn explain(&self, reading: impl AsRef<str>, okurigana: Option<&str>) -> Explanation {
        let reading = nfc(reading.as_ref());
        let okurigana = okurigana.map(nfc);
        let mut trace = Trace::default();
        let found = self.found(&reading, okurigana.as_deref(), Some(&mut trace));
        let candidates = self
            .order(&reading, found, Some(&mut trace))
            .into_iter()
            .map(|f| {
                let notes = trace.notes.remove(&f.facts.surface).unwrap_or_default();
                Explained {
                    source: self.source(f.facts.dictionary),
                    facts: f.facts,
                    origins: notes.origins,
                    okuri: f.okuri,
                    score: notes
                        .score
                        .expect("ranking scores every candidate while explaining"),
                    ranked: notes.ranked,
                    after_okuri_first: notes.after_okuri_first,
                    favorite: notes.favorite,
                }
            })
            .collect();
        let (context, context_source) = self.context();
        Explanation {
            context: context.to_owned(),
            context_source,
            history_len: self.field.history.len(),
            history_scale: self.history_scale(),
            context_strength: self.tuning.context_strength,
            ranked_by_model: self.ranking_model().is_some(),
            okuri_first_applied: trace.okuri_first_applied,
            favor_applied: trace.favor_applied,
            lookups: trace.lookups,
            dropped: trace.dropped,
            candidates,
            reading,
            okurigana,
        }
    }

    /// Puts the record of picks read from where it is kept in place.
    pub fn replace_selections(&mut self, selections: Selections) {
        self.selections = selections;
        self.selections_changed = false;
    }

    /// Puts a record of picks written elsewhere since this engine's was read
    /// in place, with the picks not yet written from here made on it.
    pub fn merge_selections(&mut self, selections: Selections) {
        self.selections = self.selections.merged_into(selections);
        self.selections_changed = self.selections.has_unwritten();
    }

    /// Tells that `written`, a record handed over since this engine's was
    /// last put in place, was written, so its picks are not made again on a
    /// record merged later. Picks made since it was handed over still are.
    pub fn selections_written(&mut self, written: &Selections) {
        self.selections.mark_written(written);
    }

    /// The record of picks to keep, when it changed since the last call.
    pub fn take_selections(&mut self) -> Option<Selections> {
        std::mem::take(&mut self.selections_changed).then(|| self.selections.clone())
    }

    /// Writes that failed since the last call. Their effect was kept in memory.
    pub fn take_write_errors(&mut self) -> Vec<WriteError> {
        self.user.take_errors()
    }

    /// The user custom dictionary as it is in memory, for a host that cannot
    /// read it back from where its lines went.
    pub fn user_dictionary(&self) -> &TextDictionary {
        self.user.dictionary()
    }

    /// Names the user custom dictionary as the source of its candidates.
    pub fn set_user_custom_name(&mut self, name: Option<String>) {
        self.user_name = name;
    }

    /// Puts the user custom dictionary read again in place, with the lines not
    /// yet written on top.
    pub fn replace_user(&mut self, user: TextDictionary) {
        self.user.replace(user);
        self.last.replace(None);
    }

    /// Carries what the field taught, the lines not yet written, and the
    /// last conversion and commit over from the engine this one replaces, so
    /// a candidate shown or committed before is still recorded, and its
    /// commit undone, by the item it was filled from, and whether and how
    /// the model ranks. The model and the functions stay this engine's own.
    pub fn take_over(&mut self, previous: Engine) {
        self.model_enabled = previous.model_enabled;
        self.tuning = previous.tuning;
        self.field = previous.field;
        self.user.absorb(previous.user);
        self.selections = previous.selections;
        self.selections_changed = previous.selections_changed;
        self.last = previous.last;
        self.committed = previous.committed;
    }

    /// Learns what the core reports happened, in its order.
    pub fn learn(&mut self, effect: &Effect) {
        // A word is kept for its reading: a candidate of letters that made
        // no kana (`pdf`) has none, and a line without one cannot be read
        // back.
        if let Effect::Committed { reading, .. }
        | Effect::Registered { reading, .. }
        | Effect::Forgotten { reading, .. }
        | Effect::Withdrawn { reading, .. } = effect
            && reading.is_empty()
        {
            return;
        }
        match effect {
            Effect::Committed {
                reading,
                okurigana,
                surface,
            } => {
                let reported = (nfc(reading), nfc(surface));
                let (reading, surface) =
                    self.recorded(reported.0.clone(), okurigana.is_some(), reported.1.clone());
                self.committed = Some((reported, (reading.clone(), surface.clone())));
                self.selections.record(&reading, &surface);
                self.selections_changed = true;
                self.field.commit(reading, surface);
            }
            Effect::Registered {
                reading,
                okurigana,
                okurigana_head,
                surface,
            } => self.register(
                &nfc(reading),
                okurigana.as_deref().map(nfc),
                okurigana_head.as_deref().map(nfc),
                &nfc(surface),
            ),
            Effect::Forgotten {
                reading,
                okurigana,
                surface,
            } => {
                let (reading, surface) =
                    self.recorded(nfc(reading), okurigana.is_some(), nfc(surface));
                self.user
                    .write(TextDictionary::hide_line(&reading, &surface));
            }
            Effect::Withdrawn {
                reading,
                okurigana,
                surface,
            } => {
                let reported = (nfc(reading), nfc(surface));
                let (reading, surface) = match self.committed.take() {
                    Some((committed, recorded)) if committed == reported => recorded,
                    _ => self.recorded(reported.0, okurigana.is_some(), reported.1),
                };
                self.selections.withdraw(&reading, &surface);
                self.selections_changed = true;
                self.field.withdraw(&reading, &surface);
            }
            Effect::Typed(text) => self.field.type_text(&nfc(text)),
            Effect::Erased(text) => self.field.erase(&nfc(text)),
            Effect::FocusMoved => {
                self.field = FieldSession::default();
                // A line the sink could not take, as when the file was
                // locked elsewhere, is not left waiting for the next one.
                self.user.flush();
            }
        }
    }

    /// The pair a candidate the core reports is recorded as, found again as
    /// it was converted. Converting with okurigana fills no placeholder.
    fn recorded(&self, reading: String, okurigana: bool, surface: String) -> (String, String) {
        if okurigana {
            return (reading, surface);
        }
        // The candidate, and the item it was filled from if any.
        let template = |all: &[CandidateFacts]| {
            all.iter()
                .find(|f| f.surface == surface)
                .map(|f| f.template.clone())
        };
        let last = match self.last.borrow().as_ref() {
            Some((converted, all)) if *converted == reading => template(all),
            _ => None,
        };
        // Found again only when that conversion did not give it, such as a
        // word registered since: running the functions again may give
        // another item this text.
        last.or_else(|| {
            template(
                &self
                    .found(&reading, None, None)
                    .into_iter()
                    .map(|f| f.facts)
                    .collect::<Vec<_>>(),
            )
        })
        .flatten()
        .unwrap_or((reading, surface))
    }

    fn register(
        &mut self,
        reading: &str,
        okurigana: Option<String>,
        head: Option<String>,
        surface: &str,
    ) {
        if let Some(registration) = placeholder_registration(reading, okurigana.as_deref(), surface)
        {
            let line = ItemLine {
                reading: &registration.reading,
                surface: &registration.surface,
                ..ItemLine::default()
            };
            self.user.write(line.to_string());
            return;
        }
        // The text format marks okurigana of one kana with an okurigana row
        // only; any other (きゃ, ー) is kept as a plain word rather than lost.
        let markable = |kana: &str| {
            let mut chars = kana.chars();
            matches!((chars.next(), chars.next()), (Some(c), None) if okuri_row(c).is_some())
        };
        // An okurigana grown past a markable first chunk is filed under that
        // chunk (か*っ 勝っ for 勝った), so its other forms going on from that
        // chunk (勝って) find the word too.
        let grown = |kana: &str, head: &str| {
            let rest = kana.strip_prefix(head)?;
            surface.strip_suffix(rest)
        };
        let (reading, okurigana, surface) = match (okurigana, head) {
            (Some(kana), _) if markable(&kana) => (reading.to_owned(), Some(kana), surface),
            (Some(kana), Some(head))
                if markable(&head)
                    && let Some(surface) = grown(&kana, &head) =>
            {
                (reading.to_owned(), Some(head), surface)
            }
            (Some(kana), _) => (format!("{reading}{kana}"), None, surface),
            (None, _) => (reading.to_owned(), None, surface),
        };
        let line = ItemLine {
            reading: &reading,
            okurigana: okurigana.as_deref(),
            surface,
            ..ItemLine::default()
        };
        self.user.write(line.to_string());
    }

    fn found(
        &self,
        reading: &str,
        okurigana: Option<&str>,
        mut trace: Option<&mut Trace>,
    ) -> Vec<Found> {
        let mut all: Vec<Found> = Vec::new();
        let user = self.user.dictionary();
        let numbers: Vec<Numbers> = match okurigana {
            Some(_) => Vec::new(),
            None => Numbers::find(reading)
                .into_iter()
                .chain(Numbers::kana(reading))
                .collect(),
        };
        let functions = self.user_functions();
        for (priority, slot) in self.slots.iter().enumerate() {
            let dictionary = slot.dictionary(user);
            let hidden = |reading: &str, surface: &str| user.is_hidden(reading, surface);
            if let Some(t) = trace.as_deref_mut() {
                t.dictionary = priority;
            }
            for mut f in found_in(
                dictionary,
                reading,
                okurigana,
                &numbers,
                functions,
                &hidden,
                trace.as_deref_mut(),
            ) {
                match all.iter_mut().find(|a| a.facts.surface == f.facts.surface) {
                    // A later dictionary's word makes what an earlier one
                    // made only from a kana number, so the candidate does
                    // not go after the others.
                    Some(a) if a.kana_filled() && !f.kana_filled() => {
                        if let Some(t) = trace.as_deref_mut() {
                            t.taken_over(&f.facts.surface, priority);
                            t.kept(&f.facts.surface);
                        }
                        f.facts.dictionary = priority;
                        f.okuri |= a.okuri;
                        *a = f;
                    }
                    Some(a) => {
                        a.okuri |= f.okuri;
                        if let Some(t) = trace.as_deref_mut() {
                            let reason = DropReason::Shadowed {
                                by: a.facts.dictionary,
                            };
                            t.left_out_gathered(&f.facts.surface, reason);
                        }
                    }
                    None => {
                        if let Some(t) = trace.as_deref_mut() {
                            t.kept(&f.facts.surface);
                        }
                        f.facts.dictionary = priority;
                        all.push(f);
                    }
                }
            }
        }
        all
    }

    /// Ranks, then brings candidates split at the mark and favorites to the
    /// front, as converting gives them. Each candidate keeps its places on
    /// the way while explaining.
    fn order(&self, reading: &str, found: Vec<Found>, mut trace: Option<&mut Trace>) -> Vec<Found> {
        let ranked = self.rank(reading, found, trace.as_deref_mut());
        if let Some(t) = trace.as_deref_mut() {
            for (place, f) in ranked.iter().enumerate() {
                t.note(&f.facts.surface).ranked = place;
            }
        }
        let ranked = self.okuri_first(reading, ranked, trace.as_deref_mut());
        if let Some(t) = trace.as_deref_mut() {
            for (place, f) in ranked.iter().enumerate() {
                t.note(&f.facts.surface).after_okuri_first = place;
            }
        }
        self.favor(reading, ranked, trace)
    }

    /// Sorts by the model's score, or by the rules without a model, then puts
    /// the candidates filled from kana numbers last.
    fn rank(&self, reading: &str, all: Vec<Found>, trace: Option<&mut Trace>) -> Vec<Found> {
        let (mut ranked, kana): (Vec<_>, Vec<_>) = self
            .rank_all(reading, all, trace)
            .into_iter()
            .partition(|f| !f.kana_filled());
        ranked.extend(kana);
        ranked
    }

    /// Sorts by the model's score; ties, and every candidate without a model,
    /// go by the rules.
    fn rank_all(
        &self,
        reading: &str,
        mut all: Vec<Found>,
        mut trace: Option<&mut Trace>,
    ) -> Vec<Found> {
        fn key(f: &Found) -> (usize, u32, usize, &[u8]) {
            (
                f.facts.dictionary,
                f.facts.cost,
                f.value,
                f.facts.surface.as_bytes(),
            )
        }
        let tie = |a: &Found, b: &Found| key(a).cmp(&key(b));
        if let Some(model) = self.ranking_model() {
            let input = self.input(reading);
            let context_model = self.residual().map(|m| (m, m.prepare(&input)));
            let history_scale = self.history_scale();
            let mut scored: Vec<(f32, Found)> = all
                .into_iter()
                .map(|f| {
                    let residual = context_model.as_ref().map_or(0.0, |(m, parts)| {
                        m.score_prepared(parts, &f.facts) * self.tuning.context_strength
                    });
                    let total = model.score_candidate(&input, &f.facts, history_scale) + residual;
                    if let Some(t) = trace.as_deref_mut() {
                        let mut features = model.features(&input, &f.facts, history_scale);
                        if context_model.is_some() {
                            features.push(("context".into(), residual));
                        }
                        t.note(&f.facts.surface).score = Some(Score::Model { total, features });
                    }
                    (total, f)
                })
                .collect();
            scored.sort_by(|(sa, a), (sb, b)| sb.total_cmp(sa).then_with(|| tie(a, b)));
            return scored.into_iter().map(|(_, f)| f).collect();
        }
        let group = |f: &Found| {
            let (reading, surface) = f.facts.recorded(reading);
            if self.field.last(reading) == Some(surface) {
                RuleGroup::LastCommit
            } else if self.field.history.iter().any(|(_, s)| s == surface) {
                RuleGroup::Committed
            } else {
                RuleGroup::Other
            }
        };
        if let Some(t) = trace {
            for f in &all {
                t.note(&f.facts.surface).score = Some(Score::Rules(group(f)));
            }
        }
        all.sort_by(|a, b| group(a).cmp(&group(b)).then_with(|| tie(a, b)));
        all
    }
}

impl Engine {
    /// The name of the dictionary at `priority` in the list.
    fn source(&self, priority: usize) -> Option<String> {
        match self.slots.get(priority)? {
            Slot::UserCustom => self.user_name.clone(),
            Slot::Dictionary(_) => None,
            Slot::Named(name, _) => Some(name.clone()),
        }
    }

    /// Brings candidates split at the okurigana mark to the front: the mark
    /// says how the reading splits, which a word of the whole reading (立ちゃ
    /// for たち*ゃ) may not. Once the reading has a commit in
    /// this field, the field's history decides instead.
    fn okuri_first(
        &self,
        reading: &str,
        ranked: Vec<Found>,
        trace: Option<&mut Trace>,
    ) -> Vec<Found> {
        if self.field.last(reading).is_some() {
            return ranked;
        }
        if let Some(t) = trace {
            t.okuri_first_applied = true;
        }
        let (mut okuri, rest): (Vec<_>, Vec<_>) = ranked.into_iter().partition(|f| f.okuri);
        okuri.extend(rest);
        okuri
    }

    /// Brings candidates picked again and again to the front, heaviest first.
    /// Once the reading, or the reading of an item a candidate filled, has a commit in
    /// this field, the field's history decides instead: a choice just made
    /// there is not overturned.
    fn favor(
        &self,
        reading: &str,
        ranked: Vec<Found>,
        mut trace: Option<&mut Trace>,
    ) -> Vec<Found> {
        let committed = |reading: &str| self.field.last(reading).is_some();
        if committed(reading)
            || ranked
                .iter()
                .any(|f| committed(f.facts.recorded(reading).0))
        {
            return ranked;
        }
        if let Some(t) = trace.as_deref_mut() {
            t.favor_applied = true;
        }
        let mut weighed: Vec<(f64, Found)> = ranked
            .into_iter()
            .map(|f| {
                let (recorded_reading, surface) = f.facts.recorded(reading);
                let weight = self.selections.weight(recorded_reading, surface);
                let favorite = (weight >= Selections::FAVORITE).then_some(weight);
                if let Some(t) = trace.as_deref_mut() {
                    t.note(&f.facts.surface).favorite = favorite;
                }
                (favorite.unwrap_or(0.0), f)
            })
            .collect();
        // Stable, so the rest keeps the order it was ranked in.
        weighed.sort_by(|a, b| b.0.total_cmp(&a.0));
        weighed.into_iter().map(|(_, f)| f).collect()
    }
}

impl Engine {
    /// Readings longer than `prefix` that start with it, to complete it
    /// with: those committed in this field, latest first; those of pairs
    /// picked again and again, heaviest first; then each dictionary's in
    /// its priority, by the cheapest word that does not conjugate, then
    /// shortest first. A reading with a placeholder is never one.
    fn completions(&self, prefix: &str) -> Vec<String> {
        if prefix.is_empty() {
            return Vec::new();
        }
        let goes_on =
            |r: &str| r.len() > prefix.len() && r.starts_with(prefix) && !r.contains(OPEN);
        let mut readings: Vec<String> = Vec::new();
        let add = |readings: &mut Vec<String>, reading: &str| {
            if goes_on(reading) && !readings.iter().any(|r| r == reading) {
                readings.push(reading.to_owned());
            }
        };
        for (reading, _) in self.field.history.iter().rev() {
            add(&mut readings, reading);
        }
        for reading in self.selections.favorite_readings(prefix) {
            add(&mut readings, reading);
        }
        let user = self.user.dictionary();
        for slot in &self.slots {
            if readings.len() >= MAX_COMPLETIONS {
                break;
            }
            let dictionary = slot.dictionary(user);
            let mut found: Vec<(u32, usize, String)> = dictionary
                .readings_from(prefix, COMPLETIONS_LOOKED_AT)
                .into_iter()
                .filter(|r| goes_on(r) && !readings.contains(r))
                .filter_map(|reading| {
                    let cheapest = dictionary
                        .lookup(&reading)
                        .into_iter()
                        .filter(|e| {
                            e.conjugation.is_none() && !user.is_hidden(&reading, &e.surface)
                        })
                        .map(|e| e.cost)
                        .min()?;
                    Some((cheapest, reading.chars().count(), reading))
                })
                .collect();
            found.sort_unstable();
            for (_, _, reading) in found {
                add(&mut readings, &reading);
            }
        }
        readings.truncate(MAX_COMPLETIONS);
        readings
    }
}

impl Converter for Engine {
    fn complete(&self, reading: &str) -> Vec<String> {
        // Looked up as NFC, but each goes on from `reading` as given: the
        // core keeps the readings that start with it.
        let normal = nfc(reading);
        self.completions(&normal)
            .into_iter()
            .filter_map(|completed| {
                let added = completed.strip_prefix(normal.as_str())?;
                Some(format!("{reading}{added}"))
            })
            .collect()
    }

    fn convert(&self, reading: &str, okurigana: Option<&str>) -> Vec<Candidate> {
        let reading = &nfc(reading);
        let okurigana = okurigana.map(nfc);
        let found = self.found(reading, okurigana.as_deref(), None);
        if okurigana.is_none() && !self.without_functions.get() {
            let facts = found.iter().map(|f| f.facts.clone()).collect();
            self.last.replace(Some((reading.clone(), facts)));
        }
        self.order(reading, found, None)
            .into_iter()
            .map(|f| Candidate {
                source: self.source(f.facts.dictionary),
                preview: None,
                surface: f.facts.surface,
            })
            .collect()
    }

    /// Converted as a key that is only tried is: the user's functions, which
    /// may count their calls, do not run, and the conversion a commit is
    /// recorded by stays the one the user made.
    fn preview(&self, reading: &str, limit: usize) -> Vec<String> {
        // Shown as converting would give them, functions and all, while the
        // conversion a commit is recorded by stays the one converted last.
        let last = self.last.take();
        let candidates = self.convert(reading, None);
        self.last.replace(last);
        candidates
            .into_iter()
            .take(limit)
            .map(|candidate| candidate.surface)
            .collect()
    }

    fn toggle_model(&self) {
        // A key only tried runs on a copy of the core, but this engine is
        // the one the key will run on: toggled here, the key would toggle
        // twice and change nothing.
        if self.without_functions.get() {
            return;
        }
        self.model_enabled.set(!self.model_enabled.get());
    }

    fn ranks_by_model(&self) -> Option<bool> {
        Some(self.ranking_model().is_some())
    }

    fn registered_text(&self, reading: &str, okurigana: Option<&str>, surface: &str) -> String {
        let reading = nfc(reading);
        let Some(registration) = placeholder_registration(&reading, okurigana, surface) else {
            if okurigana.is_none() {
                self.remember(&reading, CandidateFacts::plain(nfc(surface)));
            }
            return surface.to_owned();
        };
        let Some(text) = fill(
            &registration.surface,
            &registration.numbers,
            &reading,
            self.user_functions(),
        )
        .map(|text| nfc(&text)) else {
            return surface.to_owned();
        };
        let facts = CandidateFacts {
            template: Some((registration.reading, registration.surface)),
            ..CandidateFacts::plain(text.clone())
        };
        self.remember(&reading, facts);
        text
    }
}

/// The candidates one dictionary gives for a reading, and for each way its
/// `numbers` are put in numeric items, merged by surface at the cheapest cost. An item
/// whose recorded pair is `hidden` is left out before merging, so it takes no
/// other item of its surface with it. Each item looked at, kept or left out,
/// goes to `trace` while explaining.
fn found_in(
    dictionary: &dyn Dictionary,
    reading: &str,
    okurigana: Option<&str>,
    numbers: &[Numbers],
    functions: Option<&dyn Functions>,
    hidden: &dyn Fn(&str, &str) -> bool,
    mut trace: Option<&mut Trace>,
) -> Vec<Found> {
    let mut found: Vec<Found> = Vec::new();
    // The item, made from the candidate's surface, is made only while
    // explaining.
    let mut add = |trace: Option<&mut Trace>,
                   surface: String,
                   cost: u32,
                   built: bool,
                   template: Option<(String, String)>,
                   okuri: bool,
                   value: usize,
                   item: &dyn Fn(&str) -> OriginItem| {
        let (recorded_reading, recorded_surface) = match &template {
            Some((reading, surface)) => (reading.as_str(), surface.as_str()),
            None => (reading, surface.as_str()),
        };
        if hidden(recorded_reading, recorded_surface) {
            if let Some(t) = trace {
                let item = item(&surface);
                t.left_out(Some(surface), cost, item, DropReason::Hidden);
            }
            return;
        }
        let kana = kana_filled(template.as_ref());
        if let Some(t) = trace {
            let taken = found
                .iter()
                .find(|f| f.facts.surface == surface)
                .is_none_or(|f| f.yields_to(cost, okuri, kana));
            t.gathered(&surface, cost, item(&surface), taken);
        }
        match found.iter_mut().find(|f| f.facts.surface == surface) {
            Some(f) => {
                if f.yields_to(cost, okuri, kana) {
                    f.facts.cost = cost;
                    f.facts.built = built;
                    f.facts.template = template;
                    f.value = value;
                }
                f.okuri |= okuri;
            }
            None => found.push(Found {
                facts: CandidateFacts {
                    surface,
                    dictionary: 0,
                    cost,
                    built,
                    template,
                },
                okuri,
                value,
            }),
        }
    };
    let placeholders = |reading: &str, surface: &str| OriginItem::Placeholders {
        reading: reading.to_owned(),
        surface: surface.to_owned(),
    };
    // One lookup for each place the reading may split: the whole reading's
    // words come first, then each split's conjugating stems.
    let splits: Vec<(&str, &str, Vec<_>)> = stem_splits(reading, okurigana)
        .into_iter()
        .map(|(stem, rest)| {
            let entries = dictionary.lookup(stem);
            if let Some(t) = trace.as_deref_mut() {
                t.looked_up(LookupKey::Reading(stem.to_owned()), entries.len());
            }
            (stem, rest, entries)
        })
        .collect();
    let whole = match splits.last() {
        Some((_, "", entries)) => entries.clone(),
        _ => {
            let entries = dictionary.lookup(reading);
            if let Some(t) = trace.as_deref_mut() {
                t.looked_up(LookupKey::Reading(reading.to_owned()), entries.len());
            }
            entries
        }
    };
    for e in whole.into_iter().filter(|e| e.conjugation.is_none()) {
        if !e.surface.contains(OPEN) {
            let item = |surface: &str| OriginItem::Word {
                reading: reading.to_owned(),
                surface: surface.to_owned(),
            };
            add(
                trace.as_deref_mut(),
                e.surface,
                e.cost,
                false,
                None,
                false,
                0,
                &item,
            );
        } else if okurigana.is_some()
            // A hidden item runs no function: one may count its calls.
            || hidden(reading, &e.surface)
        {
            if let Some(t) = trace.as_deref_mut() {
                let reason = match okurigana {
                    Some(_) => DropReason::NotFilled,
                    None => DropReason::Hidden,
                };
                t.left_out(None, e.cost, placeholders(reading, &e.surface), reason);
            }
        } else {
            let filled = fill_all(&e.surface, &[], reading, functions);
            if filled.is_empty()
                && let Some(t) = trace.as_deref_mut()
            {
                let item = placeholders(reading, &e.surface);
                t.left_out(None, e.cost, item, DropReason::NotFilled);
            }
            for (value, filled) in filled.into_iter().enumerate() {
                let item = |_: &str| placeholders(reading, &e.surface);
                let template = (reading.to_owned(), filled.surface);
                add(
                    trace.as_deref_mut(),
                    nfc(&filled.text),
                    e.cost,
                    false,
                    Some(template),
                    false,
                    value,
                    &item,
                );
            }
        }
    }
    let table = ConjugationTable::builtin();
    for (stem, rest, entries) in splits {
        for e in entries {
            let Some(conjugation) = &e.conjugation else {
                continue;
            };
            let allowed = match okurigana {
                Some(_) => table.prefixes(conjugation),
                None => table.suffixes(conjugation),
            };
            let cost = e.cost.saturating_add(CONJUGATED_COST);
            let item = |_: &str| OriginItem::Conjugated {
                stem: stem.to_owned(),
                surface: e.surface.clone(),
                conjugation: conjugation.clone(),
                rest: rest.to_owned(),
            };
            if allowed.is_some_and(|set| set.contains(rest)) {
                add(
                    trace.as_deref_mut(),
                    format!("{}{rest}", e.surface),
                    cost,
                    true,
                    None,
                    // With okurigana, the stem reaches the mark.
                    okurigana.is_some(),
                    0,
                    &item,
                );
            } else if let Some(t) = trace.as_deref_mut() {
                let surface = format!("{}{rest}", e.surface);
                let item = item(&surface);
                t.left_out(Some(surface), cost, item, DropReason::NotConjugated);
            }
        }
    }
    if let Some(okurigana) = okurigana
        && let Some(stem) = reading.strip_suffix(okurigana)
        && let Some(kana) = okurigana.chars().next()
    {
        let words = okuri_lookup_by_head(dictionary, stem, kana);
        if let Some(t) = trace.as_deref_mut() {
            for head in OkuriHead::of(kana) {
                let found = words.iter().filter(|(h, _)| *h == head).count();
                let key = LookupKey::Okuri {
                    stem: stem.to_owned(),
                    head,
                };
                t.looked_up(key, found);
            }
        }
        for (head, o) in words {
            let item = |_: &str| OriginItem::Okuri {
                stem: stem.to_owned(),
                head,
                surface: o.surface.clone(),
            };
            add(
                trace.as_deref_mut(),
                format!("{}{okurigana}", o.surface),
                o.cost,
                false,
                None,
                true,
                0,
                &item,
            );
        }
    }
    for numbers in numbers {
        let items = dictionary.lookup(&numbers.reading);
        if let Some(t) = trace.as_deref_mut() {
            t.looked_up(LookupKey::Reading(numbers.reading.clone()), items.len());
        }
        for e in items.into_iter().filter(|e| e.conjugation.is_none()) {
            let item = |_: &str| placeholders(&numbers.reading, &e.surface);
            if hidden(&numbers.reading, &e.surface) {
                if let Some(t) = trace.as_deref_mut() {
                    let item = placeholders(&numbers.reading, &e.surface);
                    t.left_out(None, e.cost, item, DropReason::Hidden);
                }
                continue;
            }
            let filled = fill_all(&e.surface, &numbers.values, reading, functions);
            if filled.is_empty()
                && let Some(t) = trace.as_deref_mut()
            {
                let item = placeholders(&numbers.reading, &e.surface);
                t.left_out(None, e.cost, item, DropReason::NotFilled);
            }
            for (value, filled) in filled.into_iter().enumerate() {
                let template = (numbers.reading.clone(), filled.surface);
                add(
                    trace.as_deref_mut(),
                    nfc(&filled.text),
                    e.cost,
                    false,
                    Some(template),
                    false,
                    value,
                    &item,
                );
            }
        }
    }
    if let Some(okurigana) = okurigana {
        let fits = |f: &Found| f.facts.surface.ends_with(okurigana);
        if let Some(t) = trace {
            for f in found.iter().filter(|f| !fits(f)) {
                t.left_out_gathered(&f.facts.surface, DropReason::OkuriganaMismatch);
            }
        }
        found.retain(fits);
    }
    found
}

/// Where a reading may split into a conjugating stem and what follows it. With
/// okurigana the stem reaches at least to where the user marked it: an ichidan
/// stem takes the okurigana's kana too (食べ for TaBe).
fn stem_splits<'a>(reading: &'a str, okurigana: Option<&str>) -> Vec<(&'a str, &'a str)> {
    let shortest = match okurigana {
        Some(okurigana) => match reading.strip_suffix(okurigana) {
            Some(stem) => stem.len(),
            None => return Vec::new(),
        },
        None => 0,
    };
    reading
        .char_indices()
        .map(|(i, _)| i)
        .chain([reading.len()])
        .filter(|&i| i > 0 && i >= shortest)
        .filter(|&i| reading[i..].chars().count() <= MAX_SUFFIX_KANA)
        .map(|at| (&reading[..at], &reading[at..]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Discard;

    #[test]
    fn each_candidate_carries_what_the_model_ranks_it_by() {
        let dictionary = TextDictionary::parse("か\t書\t五段-カ行\t100\nかく\t核\t\t300\n").0;
        let engine = Engine::new(
            [Slot::UserCustom, Slot::Dictionary(Box::new(dictionary))],
            TextDictionary::parse_user_custom("").0,
            Discard,
        );
        let found = engine.found("かく", None, None);
        let book = &found
            .iter()
            .find(|f| f.facts.surface == "書く")
            .unwrap()
            .facts;
        assert_eq!((book.dictionary, book.cost, book.built), (1, 600, true));
        let core = &found
            .iter()
            .find(|f| f.facts.surface == "核")
            .unwrap()
            .facts;
        assert_eq!((core.dictionary, core.cost, core.built), (1, 300, false));
    }
}
