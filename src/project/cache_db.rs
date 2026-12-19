use crate::diagnostics::Diagnostic;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{:02x}", b);
    }
    out
}

pub fn short_hash(data: &[u8]) -> String {
    sha256_hex(data)[..12].to_string()
}

/// Transitive cache key combining a module's own hash, sorted imported module signature hashes,
/// and any compiler/target salt.
pub fn compute_transitive_key(
    own_hash: &str,
    imported_sig_hashes: &BTreeMap<String, String>,
    salt: &str,
) -> String {
    let mut buf = String::new();
    buf.push_str(own_hash);
    buf.push('|');
    for (name, sig) in imported_sig_hashes {
        buf.push_str(name);
        buf.push('=');
        buf.push_str(sig);
        buf.push(';');
    }
    buf.push('|');
    buf.push_str(salt);
    sha256_hex(buf.as_bytes())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModuleCacheRecord {
    pub source_sha256: String,
    pub sig_sha256: String,
    pub body_sha256: String,
    pub transitive_key: String,
    #[serde(default)]
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IncrementalCache {
    pub modules: BTreeMap<String, ModuleCacheRecord>,
}

impl IncrementalCache {
    pub fn cache_root() -> PathBuf {
        if let Ok(custom) = std::env::var("SABIK_CACHE_DIR") {
            return PathBuf::from(custom);
        }
        if let Ok(custom) = std::env::var("PYS_CACHE_DIR") {
            return PathBuf::from(custom);
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(".sabik").join("cache");
        }
        std::env::temp_dir().join("sabik_cache")
    }

    pub fn load_default() -> Self {
        let path = Self::cache_root().join("sig_index.json");
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(db) = serde_json::from_str::<IncrementalCache>(&text) {
                return db;
            }
        }
        Self::default()
    }

    pub fn save_default(&self) -> anyhow::Result<()> {
        let root = Self::cache_root();
        std::fs::create_dir_all(&root)?;
        let path = root.join("sig_index.json");
        let tmp = root.join(format!("sig_index.{}.tmp", std::process::id()));
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(&tmp, json)?;
        if let Err(err) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(())
    }

    /// Returns true if the module's exported signature changed compared to the last cached run.
    pub fn signature_changed(&self, module_key: &str, new_sig_sha256: &str) -> bool {
        match self.modules.get(module_key) {
            Some(prev) => prev.sig_sha256 != new_sig_sha256,
            None => true,
        }
    }
}
