//! Meaning match with a small local embedding model (Model2Vec potion-base-8M): no API, no tokens.

use std::path::Path;

use model2vec_rs::model::{StaticModel, StaticTokenizer};
use safetensors::{Dtype, SafeTensors};

use crate::error::{AppError, AppResult};

/// Turns texts into unit vectors. A trait so tests can use a fake.
pub trait Embedder: Send + Sync {
    fn embed(&self, texts: &[String]) -> Vec<Vec<f32>>;
}

/// Python's `StaticModel.encode` default: at most 512 tokens per text.
const MAX_TOKENS: usize = 512;

/// potion-base-8M, pooled exactly like the Python `model2vec` package the old watcher used:
/// cut the text to 512 x median token length characters, tokenize, drop unknown tokens, keep the
/// first 512, average their rows, normalize. (model2vec-rs cuts to 512 before dropping unknown
/// tokens, which shifts long posts by up to 0.003, so it is used here for tokenizing only.)
pub struct Model2Vec {
    tokenizer: StaticTokenizer,
    table: Vec<f32>,
    dim: usize,
}

impl Model2Vec {
    pub fn load(path: &Path) -> AppResult<Self> {
        let err = |e: &dyn std::fmt::Display| AppError::Model(e.to_string());
        let model = StaticModel::from_pretrained(path, None, None, None).map_err(|e| err(&e))?;
        let bytes = std::fs::read(path.join("model.safetensors"))?;
        let tensors = SafeTensors::deserialize(&bytes).map_err(|e| err(&e))?;
        let t = tensors.tensor("embeddings").map_err(|e| err(&e))?;
        if t.dtype() != Dtype::F32 || t.shape().len() != 2 {
            return Err(AppError::Model(format!(
                "expected f32 matrix, got {:?} {:?}",
                t.dtype(),
                t.shape()
            )));
        }
        let table = t.data().as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
        Ok(Self {
            tokenizer: model.tokenizer(),
            table,
            dim: t.shape()[1],
        })
    }

    fn encode(&self, text: &str) -> Vec<f32> {
        let cut: String = text.chars().take(MAX_TOKENS * self.tokenizer.median_token_length()).collect();
        let mut ids = self.tokenizer.tokenize(&cut, None);
        ids.truncate(MAX_TOKENS);
        let mut sum = vec![0.0f32; self.dim];
        for id in &ids {
            let row = &self.table[*id as usize * self.dim..(*id as usize + 1) * self.dim];
            sum.iter_mut().zip(row).for_each(|(s, r)| *s += r);
        }
        let n = ids.len().max(1) as f32;
        sum.iter_mut().for_each(|s| *s /= n);
        unit(sum)
    }
}

impl Embedder for Model2Vec {
    fn embed(&self, texts: &[String]) -> Vec<Vec<f32>> {
        texts.iter().map(|t| self.encode(t)).collect()
    }
}

pub fn unit(mut v: Vec<f32>) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n == 0.0 {
        return v;
    }
    v.iter_mut().for_each(|x| *x /= n);
    v
}

pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Similarity of each text to one reference text.
pub fn similarity_to(embedder: &dyn Embedder, reference: &str, texts: &[String]) -> Vec<f32> {
    let mut all = Vec::with_capacity(texts.len() + 1);
    all.push(reference.to_string());
    all.extend(texts.iter().cloned());
    let vecs = embedder.embed(&all);
    vecs[1..].iter().map(|v| dot(v, &vecs[0])).collect()
}
