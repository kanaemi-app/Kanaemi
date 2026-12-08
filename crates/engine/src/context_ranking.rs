//! A context-only residual paired with one immutable base ranking model.
use crate::{ModelError, RankingModel};
use std::fs::File;
use std::io::Read;
use std::path::Path;

pub const CONTEXT_MODEL_FORMAT_VERSION: u32 = 1;
const MAGIC: &[u8; 8] = b"KANAEMIC";
const HEADER: usize = 32;
const MAX_LEN: u64 = HEADER as u64 + (4 << 22);

/// The context features, sorted so training and inference sum in one order.
fn features(context: &str) -> Vec<String> {
    let chars: Vec<_> = context
        .chars()
        .rev()
        .take(32)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let mut features = Vec::new();
    for n in 1..=6 {
        if chars.len() >= n {
            features.push(format!(
                "s{n}|{}",
                chars[chars.len() - n..].iter().collect::<String>()
            ));
        }
    }
    for &c in &chars {
        if !c.is_whitespace() && !"。、！？「」（）()!?.,".contains(c) {
            features.push(format!("g|{c}"));
        }
    }
    features.sort();
    features.dedup();
    features
}

fn indices(names: &[String], surface: &str, bits: u8) -> Vec<usize> {
    let mask = (1u64 << bits) - 1;
    let mut key = Vec::new();
    names
        .iter()
        .map(|feature| {
            key.clear();
            key.extend_from_slice(feature.as_bytes());
            key.push(0x1f);
            key.extend_from_slice(surface.as_bytes());
            (xxhash_rust::xxh3::xxh3_64(&key) & mask) as usize
        })
        .collect()
}

/// The same indices the runtime scores. `surface` is the candidate's recorded
/// surface, so numeric placeholders share what they learn.
///
/// # Panics
/// Panics when `bits` is outside 10..=22.
pub fn context_feature_indices(context: &str, surface: &str, bits: u8) -> Vec<usize> {
    assert!(
        (10..=22).contains(&bits),
        "the context hash bits are out of range"
    );
    indices(&features(context), surface, bits)
}

/// A separately trained residual; absent, mismatched or disabled, the base
/// model's ordering is unchanged.
pub struct ContextModel {
    base: u64,
    bits: u8,
    weights: Vec<f32>,
}
impl ContextModel {
    pub fn from_weights(
        base: &RankingModel,
        bits: u8,
        weights: Vec<f32>,
    ) -> Result<Self, ModelError> {
        if !(10..=22).contains(&bits) || weights.len() != 1usize << bits {
            return Err(ModelError::Malformed(
                "the context weights are not 2^bits long",
            ));
        }
        if !weights.iter().all(|w| w.is_finite()) {
            return Err(ModelError::Malformed("a context weight is not finite"));
        }
        Ok(Self {
            base: base.fingerprint(),
            bits,
            weights,
        })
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
        if b.len() < HEADER || &b[..8] != MAGIC {
            return Err(ModelError::Magic);
        }
        let version = u32::from_le_bytes(b[8..12].try_into().expect("four bytes"));
        if version != CONTEXT_MODEL_FORMAT_VERSION {
            return Err(ModelError::Version(version));
        }
        let bits = b[12];
        if !(10..=22).contains(&bits) || b[13..16] != [0; 3] || b.len() != HEADER + (4 << bits) {
            return Err(ModelError::Malformed(
                "invalid context model header or length",
            ));
        }
        let checksum = u64::from_le_bytes(b[24..32].try_into().expect("eight bytes"));
        if xxhash_rust::xxh3::xxh3_64(&b[HEADER..]) != checksum {
            return Err(ModelError::Checksum);
        }
        let weights: Vec<_> = b[HEADER..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|w| f32::from_le_bytes(*w))
            .collect();
        if !weights.iter().all(|w| w.is_finite()) {
            return Err(ModelError::Malformed("a context weight is not finite"));
        }
        Ok(Self {
            base: u64::from_le_bytes(b[16..24].try_into().expect("eight bytes")),
            bits,
            weights,
        })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let body: Vec<_> = self.weights.iter().flat_map(|w| w.to_le_bytes()).collect();
        let mut out = MAGIC.to_vec();
        out.extend_from_slice(&CONTEXT_MODEL_FORMAT_VERSION.to_le_bytes());
        out.extend_from_slice(&[self.bits, 0, 0, 0]);
        out.extend_from_slice(&self.base.to_le_bytes());
        out.extend_from_slice(&xxhash_rust::xxh3::xxh3_64(&body).to_le_bytes());
        out.extend(body);
        out
    }
    pub fn is_for(&self, base: &RankingModel) -> bool {
        self.base == base.fingerprint()
    }
    pub fn score(&self, context: &str, surface: &str) -> f32 {
        self.score_prepared(&features(context), surface)
    }
    pub(crate) fn prepare(&self, context: &str) -> Vec<String> {
        features(context)
    }
    pub(crate) fn score_prepared(&self, features: &[String], surface: &str) -> f32 {
        indices(features, surface, self.bits)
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

    fn residual(base: &RankingModel) -> ContextModel {
        let mut weights = vec![0.0; 1024];
        for i in context_feature_indices("税の話。今日も期限までにきちんと", "納め", 10)
        {
            weights[i] += 1.0;
        }
        ContextModel::from_weights(base, 10, weights).unwrap()
    }

    #[test]
    fn context_changes_the_order_but_another_base_and_a_toggle_do_not_use_it() {
        let base = Arc::new(base(0.0));
        let model = Arc::new(residual(&base));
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
    }

    #[test]
    fn the_file_preserves_the_base_identity_and_rejects_damage() {
        let base = base(0.0);
        let model = residual(&base);
        let bytes = model.to_bytes();
        let read = ContextModel::from_bytes(&bytes).unwrap();
        assert!(read.is_for(&base));
        assert!(!read.is_for(&self::base(0.25)));
        assert_eq!(read.score("税", "納め"), model.score("税", "納め"));
        let mut damaged = bytes.clone();
        damaged[32] ^= 1;
        assert!(ContextModel::from_bytes(&damaged).is_err());
        let mut reserved = bytes.clone();
        reserved[13] = 1;
        assert!(ContextModel::from_bytes(&reserved).is_err());
        assert!(ContextModel::from_bytes(&bytes[..bytes.len() - 1]).is_err());
        assert!(ContextModel::from_weights(&base, 9, vec![0.0; 512]).is_err());
        assert!(ContextModel::from_weights(&base, 10, vec![f32::NAN; 1024]).is_err());
    }
}
