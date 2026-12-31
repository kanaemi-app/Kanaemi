//! Looking a reading up and ranking its candidates, on a dictionary as large
//! as the ones users install, with a ranking model.

use std::fs;
use std::hint::black_box;
use std::io;
use std::sync::Arc;

use criterion::{Criterion, criterion_group, criterion_main};
use kanaemi_bench_support::{fresh_dir, ranking_model, reading, text_dictionary};
use kanaemi_core::{Converter, Effect};
use kanaemi_engine::{
    BinaryDictionary, ContextModel, Dictionary, Engine, LineSink, RankingModel, Slot,
    TextDictionary, convert_text,
};

const READINGS: usize = 200_000;
const MODEL_BITS: u8 = 20;
/// The widest context residual a user installs.
const CONTEXT_MODEL_BITS: u8 = 22;
/// Text committed before the conversions that rank with context: longer than
/// any context the engine keeps, in the scripts a document mixes.
const CONTEXT: &str = "昨日、東京のデータベースの講演で Rust のサーバーが落ちた話を聞いた。\
    税金の期限は今日までで、計算が合わないので銀行へ行って書類を納めた。\
    人に会う前に資料を読み、記者の質問に答えてから汽車で帰った。\
    夜は Python のドキュメントを訳し、漢字の変換で収めると納めるを間違えた。";
/// Readings of the dictionary looked up one after another, so no single
/// reading's luck decides the result.
const SPREAD: usize = 64;

struct Discard;

impl LineSink for Discard {
    fn append(&mut self, _line: &str) -> io::Result<()> {
        Ok(())
    }
}

fn engine(dictionary: Box<dyn Dictionary>, model: &Arc<RankingModel>) -> Engine {
    let (user, _) = TextDictionary::parse_user_custom("");
    let mut engine = Engine::new([Slot::Dictionary(dictionary)], user, Discard);
    engine.set_model(Some(model.clone()));
    engine
}

fn conversion(c: &mut Criterion) {
    let dir = fresh_dir("engine-conversion");
    let text = text_dictionary(READINGS);
    let binary_path = dir.join("words.kdic");
    fs::write(&binary_path, convert_text(&text).0).unwrap();
    let model_path = dir.join("ranking.model");
    fs::write(&model_path, ranking_model(MODEL_BITS)).unwrap();
    let model = Arc::new(RankingModel::open(&model_path).unwrap());
    let engines = [
        (
            "text",
            engine(Box::new(TextDictionary::parse(&text).0), &model),
        ),
        (
            "binary",
            engine(
                Box::new(BinaryDictionary::open(&binary_path).unwrap()),
                &model,
            ),
        ),
    ];
    let spread: Vec<String> = (0..SPREAD)
        .map(|i| reading(i * (READINGS / SPREAD)))
        .collect();

    for (kind, engine) in &engines {
        // Each case measures what its name says only while it finds that.
        assert!(engine.convert("こう", None).len() > 30, "{kind}");
        assert!(!engine.convert("かく", Some("く")).is_empty(), "{kind}");
        assert!(!engine.convert("１２こ", None).is_empty(), "{kind}");
        assert!(spread.iter().all(|r| !engine.convert(r, None).is_empty()));

        let mut group = c.benchmark_group(format!("convert/{kind}"));
        group.bench_function("few", |b| {
            b.iter(|| engine.convert(black_box("かんじ"), None))
        });
        group.bench_function("many", |b| {
            b.iter(|| engine.convert(black_box("こう"), None))
        });
        group.bench_function("none", |b| {
            b.iter(|| engine.convert(black_box("ぬぬぬぬぬ"), None))
        });
        group.bench_function("okurigana", |b| {
            b.iter(|| engine.convert(black_box("かく"), Some("く")))
        });
        group.bench_function("number", |b| {
            b.iter(|| engine.convert(black_box("１２こ"), None))
        });
        group.bench_function(format!("spread-{SPREAD}"), |b| {
            b.iter(|| {
                for reading in &spread {
                    black_box(engine.convert(reading, None));
                }
            })
        });
        group.finish();
    }
}

/// Ranking with a context residual against ranking without one, in a field
/// with a long committed text and a commit in its history, so that every
/// feature of the residual is made.
fn context(c: &mut Criterion) {
    let dir = fresh_dir("engine-context");
    let text = text_dictionary(READINGS);
    let model_path = dir.join("ranking.model");
    fs::write(&model_path, ranking_model(MODEL_BITS)).unwrap();
    let model = Arc::new(RankingModel::open(&model_path).unwrap());
    let weights: Vec<f32> = (0..1usize << CONTEXT_MODEL_BITS)
        .map(|i| ((i % 7) as f32 - 3.0) * 0.01)
        .collect();
    let residual =
        Arc::new(ContextModel::from_weights(&model, CONTEXT_MODEL_BITS, weights, 0.5).unwrap());
    let field = |residual: Option<Arc<ContextModel>>| {
        let mut engine = engine(Box::new(TextDictionary::parse(&text).0), &model);
        engine.set_context_model(residual);
        engine.learn(&Effect::Committed {
            reading: "きしゃ".into(),
            okurigana: None,
            surface: "記者".into(),
        });
        engine.learn(&Effect::Typed(CONTEXT.into()));
        engine
    };
    let engines = [("without", field(None)), ("with", field(Some(residual)))];
    assert!(CONTEXT.chars().count() >= 128);
    for (kind, engine) in &engines {
        assert_eq!(engine.convert("かんじ", None).len(), 5, "{kind}");
        assert_eq!(engine.convert("こう", None).len(), 47, "{kind}");
    }

    let mut group = c.benchmark_group("convert/context");
    for (kind, engine) in &engines {
        group.bench_function(format!("few-{kind}"), |b| {
            b.iter(|| engine.convert(black_box("かんじ"), None))
        });
        group.bench_function(format!("many-{kind}"), |b| {
            b.iter(|| engine.convert(black_box("こう"), None))
        });
    }
    group.finish();
}

criterion_group!(benches, conversion, context);
criterion_main!(benches);
