//! Local, pinned sentence embeddings for semantic search.
use std::io;
use std::path::Path;

use candle_core::{Device, Tensor};
use candle_nn::VarBuilder;
use candle_transformers::models::bert::{BertModel, Config, DTYPE};
use sha2::{Digest, Sha256};
use tokenizers::{Tokenizer, TruncationParams};

pub const MODEL_ID: &str =
    "sentence-transformers/all-MiniLM-L6-v2@1110a243fdf4706b3f48f1d95db1a4f5529b4d41";
pub const DIMENSIONS: usize = 384;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub struct Embedder {
    model: BertModel,
    tokenizer: Tokenizer,
}

fn verified_file(directory: &Path, name: &str, expected: &str) -> Result<Vec<u8>> {
    let bytes = std::fs::read(directory.join(name))?;
    let actual = format!("{:x}", Sha256::digest(&bytes));
    if actual != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("model file {name} has checksum {actual}, expected {expected}"),
        )
        .into());
    }
    Ok(bytes)
}

impl Embedder {
    /// Load the pinned model from a directory populated by the user.
    pub fn load(directory: &Path) -> Result<Self> {
        let config = verified_file(
            directory,
            "config.json",
            "953f9c0d463486b10a6871cc2fd59f223b2c70184f49815e7efbcab5d8908b41",
        )?;
        let tokenizer = verified_file(
            directory,
            "tokenizer.json",
            "be50c3628f2bf5bb5e3a7f17b1f74611b2561a3a27eeab05e5aa30f411572037",
        )?;
        let weights = verified_file(
            directory,
            "model.safetensors",
            "53aa51172d142c89d9012cce15ae4d6cc0ca6895895114379cacb4fab128d9db",
        )?;
        let config: Config = serde_json::from_slice(&config)?;
        let mut tokenizer =
            Tokenizer::from_bytes(tokenizer).map_err(|e| io::Error::other(e.to_string()))?;
        tokenizer.with_padding(None);
        tokenizer
            .with_truncation(Some(TruncationParams {
                max_length: 256,
                ..Default::default()
            }))
            .map_err(|e| io::Error::other(e.to_string()))?;
        let device = Device::Cpu;
        let weights = VarBuilder::from_buffered_safetensors(weights, DTYPE, &device)?;
        let model = BertModel::load(weights, &config)?;
        Ok(Self { model, tokenizer })
    }

    /// Embed one input with mean pooling and L2 normalization.
    pub fn embed(&self, text: &str) -> Result<Vec<f32>> {
        let encoding = self
            .tokenizer
            .encode(text, true)
            .map_err(|e| io::Error::other(e.to_string()))?;
        let ids = Tensor::new(encoding.get_ids(), &self.model.device)?.unsqueeze(0)?;
        let types = ids.zeros_like()?;
        let states = self.model.forward(&ids, &types, None)?;
        let count = encoding.get_ids().len();
        let pooled = (states.sum(1)? / count as f64)?.squeeze(0)?;
        let mut vector = pooled.to_vec1::<f32>()?;
        if vector.len() != DIMENSIONS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "embedding model returned an unexpected dimension",
            )
            .into());
        }
        let norm = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
        if !norm.is_finite() || norm == 0.0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "embedding model returned an invalid vector",
            )
            .into());
        }
        for value in &mut vector {
            *value /= norm;
        }
        Ok(vector)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_wrong_model_files() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("config.json"), "{}").unwrap();
        let error = match Embedder::load(directory.path()) {
            Ok(_) => panic!("invalid config was accepted"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("checksum"));
    }

    #[test]
    fn embeds_with_the_pinned_local_model() {
        let Some(path) = std::env::var_os("OKF_TEST_MODEL_DIR") else {
            return;
        };
        let model = Embedder::load(Path::new(&path)).unwrap();
        let first = model.embed("The cat sits outside").unwrap();
        let second = model.embed("The cat plays in the garden").unwrap();
        let unrelated = model.embed("I love pasta").unwrap();
        assert_eq!(first.len(), DIMENSIONS);
        let norm = first.iter().map(|v| v * v).sum::<f32>();
        assert!((norm - 1.0).abs() < 1e-5);
        let similarity = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
        let related = similarity(&first, &second);
        assert!(
            (related - 0.67878854).abs() < 1e-5,
            "unexpected reference similarity: {related}"
        );
        assert!(related > similarity(&first, &unrelated));
    }
}
