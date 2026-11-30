//! Large file cache for rootfs images
//!
//! Provides LRU-based caching for large files (e.g., 2GB rootfs images)
//! with atomic writes and persistent index.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use elastos_common::{ElastosError, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

/// Default cache size limit: 50GB
const DEFAULT_CACHE_SIZE_BYTES: u64 = 50 * 1024 * 1024 * 1024;

/// Configuration for the large file cache
#[derive(Debug, Clone)]
pub struct LargeCacheConfig {
    /// Root directory for the cache
    pub cache_dir: PathBuf,
    /// Maximum cache size in bytes
    pub max_size_bytes: u64,
}

impl Default for LargeCacheConfig {
    fn default() -> Self {
        let cache_dir = dirs::cache_dir()
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join("elastos")
            .join("rootfs-cache");

        Self {
            cache_dir,
            max_size_bytes: DEFAULT_CACHE_SIZE_BYTES,
        }
    }
}

/// Entry in the cache index
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheEntry {
    /// CID of the content
    cid: String,
    /// Relative path within cache directory
    path: String,
    /// Size in bytes
    size: u64,
    /// Position in the access sequence, used for LRU order: higher is more recent.
    /// Older builds stored Unix epoch seconds under the same name; those values load
    /// unchanged and rank below every new access (see `CacheIndex::seed_access_seq`).
    #[serde(rename = "last_accessed")]
    access_seq: u64,
}

/// Persistent cache index
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct CacheIndex {
    /// Entries keyed by CID
    entries: HashMap<String, CacheEntry>,
    /// Total size of all cached files
    total_size: u64,
    /// Next access sequence value; derived from the entries on load, never stored
    #[serde(skip)]
    next_access_seq: u64,
}

impl CacheIndex {
    /// Start the sequence above every loaded value, so entries read from disk keep
    /// their order among themselves and rank below any access made from now on.
    fn seed_access_seq(&mut self) {
        let max = self.entries.values().map(|e| e.access_seq).max();
        self.next_access_seq = max.unwrap_or(0).saturating_add(1);
    }

    /// Take the next sequence value. Callers hold the index write lock, so the order
    /// of values is the order of accesses, whatever the wall clock does.
    fn next_access_seq(&mut self) -> u64 {
        let seq = self.next_access_seq;
        self.next_access_seq = seq.saturating_add(1);
        seq
    }
}

/// Large file cache with LRU eviction
pub struct LargeFileCache {
    config: LargeCacheConfig,
    index: RwLock<CacheIndex>,
}

impl LargeFileCache {
    /// Create a new large file cache
    pub async fn new(config: LargeCacheConfig) -> Result<Self> {
        // Create cache directory
        tokio::fs::create_dir_all(&config.cache_dir)
            .await
            .map_err(|e| ElastosError::Storage(format!("Failed to create cache dir: {}", e)))?;

        // Load or create index
        let index = Self::load_index(&config.cache_dir).await?;

        Ok(Self {
            config,
            index: RwLock::new(index),
        })
    }

    /// Create with default configuration
    pub async fn with_defaults() -> Result<Self> {
        Self::new(LargeCacheConfig::default()).await
    }

    /// Load index from disk or create empty
    async fn load_index(cache_dir: &Path) -> Result<CacheIndex> {
        let index_path = cache_dir.join("index.json");

        let mut index = if index_path.exists() {
            let data = tokio::fs::read_to_string(&index_path)
                .await
                .map_err(|e| ElastosError::Storage(format!("Failed to read cache index: {}", e)))?;

            serde_json::from_str(&data)
                .map_err(|e| ElastosError::Storage(format!("Failed to parse cache index: {}", e)))?
        } else {
            CacheIndex::default()
        };
        index.seed_access_seq();
        Ok(index)
    }

    /// Save index to disk
    async fn save_index(&self) -> Result<()> {
        let index = self.index.read().await;
        let index_path = self.config.cache_dir.join("index.json");

        let data = serde_json::to_string_pretty(&*index).map_err(|e| {
            ElastosError::Storage(format!("Failed to serialize cache index: {}", e))
        })?;

        // Atomic write via temp file
        let temp_path = index_path.with_extension("json.tmp");
        tokio::fs::write(&temp_path, &data)
            .await
            .map_err(|e| ElastosError::Storage(format!("Failed to write cache index: {}", e)))?;

        tokio::fs::rename(&temp_path, &index_path)
            .await
            .map_err(|e| ElastosError::Storage(format!("Failed to rename cache index: {}", e)))?;

        Ok(())
    }

    /// Check if a CID is cached
    pub async fn contains(&self, cid: &str) -> bool {
        let index = self.index.read().await;
        if let Some(entry) = index.entries.get(cid) {
            // Verify file still exists
            let path = self.config.cache_dir.join(&entry.path);
            path.exists()
        } else {
            false
        }
    }

    /// Get the path to a cached file, marking it as the most recently used
    pub async fn get(&self, cid: &str) -> Option<PathBuf> {
        let mut index = self.index.write().await;
        let seq = index.next_access_seq();

        if let Some(entry) = index.entries.get_mut(cid) {
            let path = self.config.cache_dir.join(&entry.path);
            if path.exists() {
                entry.access_seq = seq;
                drop(index);
                let _ = self.save_index().await;
                return Some(path);
            }
        }

        None
    }

    /// Get the path where a CID should be cached (for writing)
    pub fn cache_path(&self, cid: &str) -> PathBuf {
        self.config.cache_dir.join(cid)
    }

    /// Get a temporary path for atomic download
    pub fn temp_path(&self, cid: &str) -> PathBuf {
        self.config.cache_dir.join(format!("{}.downloading", cid))
    }

    /// Register a file in the cache after download
    ///
    /// This should be called after successfully downloading a file to the temp path
    /// and renaming it to the cache path.
    pub async fn register(&self, cid: &str, size: u64) -> Result<PathBuf> {
        let cache_path = self.cache_path(cid);
        let temp_path = self.temp_path(cid);

        // Move temp file to final location
        if temp_path.exists() {
            tokio::fs::rename(&temp_path, &cache_path)
                .await
                .map_err(|e| {
                    ElastosError::Storage(format!("Failed to finalize cached file: {}", e))
                })?;
        }

        // Verify the file exists
        if !cache_path.exists() {
            return Err(ElastosError::Storage(format!(
                "Cached file not found after registration: {}",
                cache_path.display()
            )));
        }

        // Evict old entries if needed
        self.evict_if_needed(size).await?;

        // Add to index
        let mut index = self.index.write().await;
        let entry = CacheEntry {
            cid: cid.to_string(),
            path: cid.to_string(),
            size,
            access_seq: index.next_access_seq(),
        };

        index.total_size += size;
        index.entries.insert(cid.to_string(), entry);

        drop(index);
        self.save_index().await?;

        tracing::info!("Cached rootfs {} ({} MB)", cid, size / (1024 * 1024));

        Ok(cache_path)
    }

    /// Evict old entries to make room for new file
    async fn evict_if_needed(&self, new_size: u64) -> Result<()> {
        let mut index = self.index.write().await;

        // Check if eviction is needed
        if index.total_size + new_size <= self.config.max_size_bytes {
            return Ok(());
        }

        // Least recently used first; equal values (only possible from an index other
        // writers shared) fall back to CID order rather than HashMap order
        let mut entries: Vec<_> = index.entries.values().cloned().collect();
        entries.sort_by(|a, b| (a.access_seq, &a.cid).cmp(&(b.access_seq, &b.cid)));

        let target_size = self.config.max_size_bytes.saturating_sub(new_size);
        let mut to_remove = Vec::new();

        for entry in entries {
            if index.total_size <= target_size {
                break;
            }

            to_remove.push(entry.cid.clone());
            index.total_size = index.total_size.saturating_sub(entry.size);
        }

        // Remove evicted entries
        for cid in &to_remove {
            if let Some(entry) = index.entries.remove(cid) {
                let path = self.config.cache_dir.join(&entry.path);
                if path.exists() {
                    if let Err(e) = tokio::fs::remove_file(&path).await {
                        tracing::warn!("Failed to remove evicted cache file: {}", e);
                    } else {
                        tracing::info!("Evicted cached rootfs: {}", cid);
                    }
                }
            }
        }

        Ok(())
    }

    /// Remove a specific entry from the cache
    pub async fn remove(&self, cid: &str) -> Result<()> {
        let mut index = self.index.write().await;

        if let Some(entry) = index.entries.remove(cid) {
            index.total_size = index.total_size.saturating_sub(entry.size);

            let path = self.config.cache_dir.join(&entry.path);
            if path.exists() {
                tokio::fs::remove_file(&path).await.map_err(|e| {
                    ElastosError::Storage(format!("Failed to remove cache file: {}", e))
                })?;
            }

            drop(index);
            self.save_index().await?;
        }

        Ok(())
    }

    /// Get cache statistics
    pub async fn stats(&self) -> CacheStats {
        let index = self.index.read().await;
        CacheStats {
            entry_count: index.entries.len(),
            total_size: index.total_size,
            max_size: self.config.max_size_bytes,
        }
    }

    /// Get the cache directory path
    pub fn cache_dir(&self) -> &Path {
        &self.config.cache_dir
    }
}

/// Cache statistics
#[derive(Debug, Clone)]
pub struct CacheStats {
    pub entry_count: usize,
    pub total_size: u64,
    pub max_size: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn test_large_cache_basic() {
        let temp = tempdir().unwrap();
        let config = LargeCacheConfig {
            cache_dir: temp.path().to_path_buf(),
            max_size_bytes: 1024 * 1024 * 100, // 100MB
        };

        let cache = LargeFileCache::new(config).await.unwrap();

        // Initially empty
        assert!(!cache.contains("QmTest123").await);
        assert!(cache.get("QmTest123").await.is_none());
    }

    #[tokio::test]
    async fn test_large_cache_register() {
        let temp = tempdir().unwrap();
        let config = LargeCacheConfig {
            cache_dir: temp.path().to_path_buf(),
            max_size_bytes: 1024 * 1024 * 100,
        };

        let cache = LargeFileCache::new(config).await.unwrap();

        let cid = "QmTestCid456";
        let test_data = b"test content for caching";

        // Write to temp path first
        let temp_path = cache.temp_path(cid);
        tokio::fs::write(&temp_path, test_data).await.unwrap();

        // Register the file
        let cached_path = cache.register(cid, test_data.len() as u64).await.unwrap();

        // Now it should be found
        assert!(cache.contains(cid).await);

        let retrieved_path = cache.get(cid).await.unwrap();
        assert_eq!(retrieved_path, cached_path);

        // Verify content
        let content = tokio::fs::read(&retrieved_path).await.unwrap();
        assert_eq!(content, test_data);
    }

    #[tokio::test]
    async fn test_large_cache_eviction() {
        let temp = tempdir().unwrap();
        let config = LargeCacheConfig {
            cache_dir: temp.path().to_path_buf(),
            max_size_bytes: 300, // Very small for testing
        };

        let cache = LargeFileCache::new(config).await.unwrap();

        // Add first file (100 bytes)
        let cid1 = "QmFirst100";
        tokio::fs::write(cache.temp_path(cid1), vec![0u8; 100])
            .await
            .unwrap();
        cache.register(cid1, 100).await.unwrap();
        assert!(cache.contains(cid1).await);

        // Add second file (100 bytes)
        let cid2 = "QmSecond100";
        tokio::fs::write(cache.temp_path(cid2), vec![0u8; 100])
            .await
            .unwrap();
        cache.register(cid2, 100).await.unwrap();
        assert!(cache.contains(cid2).await);

        // Access first, making it more recently used than second (no sleep needed:
        // order comes from the access sequence, not the wall clock)
        cache.get(cid1).await;

        // Add third file (200 bytes) - should evict second (least recently used)
        let cid3 = "QmThird200";
        tokio::fs::write(cache.temp_path(cid3), vec![0u8; 200])
            .await
            .unwrap();
        cache.register(cid3, 200).await.unwrap();

        // Third should exist (just added)
        assert!(cache.contains(cid3).await);
        // First should still exist (accessed more recently than second)
        assert!(cache.contains(cid1).await);
        // Second should be evicted (least recently used)
        assert!(!cache.contains(cid2).await);
    }

    /// Write `size` bytes to the temp path of `cid` and register it.
    async fn put(cache: &LargeFileCache, cid: &str, size: usize) {
        tokio::fs::write(cache.temp_path(cid), vec![0u8; size])
            .await
            .unwrap();
        cache.register(cid, size as u64).await.unwrap();
    }

    /// A 300-byte cache over `dir`, loading any index already there.
    async fn small_cache(dir: &Path) -> LargeFileCache {
        let config = LargeCacheConfig {
            cache_dir: dir.to_path_buf(),
            max_size_bytes: 300,
        };
        LargeFileCache::new(config).await.unwrap()
    }

    /// The index exactly as the earlier wall-clock build wrote it (serde_json pretty
    /// print, `last_accessed` in Unix epoch seconds), with both files present on disk.
    async fn write_old_index(dir: &Path, first: (&str, u64), second: (&str, u64)) {
        for cid in [first.0, second.0] {
            tokio::fs::write(dir.join(cid), vec![0u8; 100])
                .await
                .unwrap();
        }
        let index = format!(
            r#"{{
  "entries": {{
    "{a}": {{
      "cid": "{a}",
      "path": "{a}",
      "size": 100,
      "last_accessed": {ta}
    }},
    "{b}": {{
      "cid": "{b}",
      "path": "{b}",
      "size": 100,
      "last_accessed": {tb}
    }}
  }},
  "total_size": 200
}}"#,
            a = first.0,
            ta = first.1,
            b = second.0,
            tb = second.1,
        );
        tokio::fs::write(dir.join("index.json"), index)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn test_large_cache_order_survives_restart() {
        let temp = tempdir().unwrap();
        {
            let cache = small_cache(temp.path()).await;
            put(&cache, "QmFirst100", 100).await;
            put(&cache, "QmSecond100", 100).await;
            assert!(cache.get("QmFirst100").await.is_some());
        }

        // A fresh cache over the same directory reloads the index from disk.
        let cache = small_cache(temp.path()).await;
        put(&cache, "QmThird200", 200).await;

        assert!(cache.contains("QmThird200").await);
        assert!(cache.contains("QmFirst100").await);
        assert!(!cache.contains("QmSecond100").await);
    }

    /// An entry was last used while the wall clock ran ahead; the clock then stepped
    /// back (the WSL2 time-sync shape). A later access must still rank as newer.
    #[tokio::test]
    async fn test_large_cache_clock_step_back_keeps_order() {
        let temp = tempdir().unwrap();
        let ahead = 4_000_000_000; // year 2096: a stamp from a clock far ahead of now
        write_old_index(temp.path(), ("QmFirst100", 1), ("QmSecond100", ahead)).await;

        let cache = small_cache(temp.path()).await;
        assert!(cache.get("QmFirst100").await.is_some());
        put(&cache, "QmThird200", 200).await;

        assert!(cache.contains("QmThird200").await);
        assert!(cache.contains("QmFirst100").await);
        assert!(!cache.contains("QmSecond100").await);
    }

    /// Accesses that land in the same wall-clock second keep their order: every round
    /// runs with no sleep, so a one-second stamp would tie and leave the pick to
    /// HashMap order (about one round in two). Thirty-two rounds make a pass by luck
    /// about one in four billion.
    #[tokio::test]
    async fn test_large_cache_same_second_accesses_keep_order() {
        for _ in 0..32 {
            let temp = tempdir().unwrap();
            let cache = small_cache(temp.path()).await;
            put(&cache, "QmFirst100", 100).await;
            put(&cache, "QmSecond100", 100).await;
            assert!(cache.get("QmFirst100").await.is_some());
            put(&cache, "QmThird200", 200).await;

            assert!(cache.contains("QmFirst100").await);
            assert!(!cache.contains("QmSecond100").await);
        }
    }

    #[tokio::test]
    async fn test_large_cache_loads_old_index() {
        let temp = tempdir().unwrap();
        write_old_index(
            temp.path(),
            ("QmOlder100", 1_764_000_000),
            ("QmNewer100", 1_764_000_060),
        )
        .await;

        let cache = small_cache(temp.path()).await;
        let stats = cache.stats().await;
        assert_eq!(stats.entry_count, 2);
        assert_eq!(stats.total_size, 200);
        assert!(cache.contains("QmOlder100").await);
        assert!(cache.contains("QmNewer100").await);

        // The old stamps still order the old entries: the older one goes first.
        put(&cache, "QmThird100", 100).await;
        put(&cache, "QmFourth100", 100).await;
        assert!(!cache.contains("QmOlder100").await);
        assert!(cache.contains("QmNewer100").await);
        assert!(cache.contains("QmThird100").await);
        assert!(cache.contains("QmFourth100").await);
    }

    #[tokio::test]
    async fn test_large_cache_stats() {
        let temp = tempdir().unwrap();
        let config = LargeCacheConfig {
            cache_dir: temp.path().to_path_buf(),
            max_size_bytes: 1024 * 1024,
        };

        let cache = LargeFileCache::new(config).await.unwrap();

        let stats = cache.stats().await;
        assert_eq!(stats.entry_count, 0);
        assert_eq!(stats.total_size, 0);

        // Add a file
        let cid = "QmStats";
        tokio::fs::write(cache.temp_path(cid), vec![0u8; 500])
            .await
            .unwrap();
        cache.register(cid, 500).await.unwrap();

        let stats = cache.stats().await;
        assert_eq!(stats.entry_count, 1);
        assert_eq!(stats.total_size, 500);
    }
}
