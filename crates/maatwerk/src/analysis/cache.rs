//! Analysis cache (DESIGN §6.4): location, key, `manifest.json`, small file helpers.
//!
//! ```text
//! <cache root>/<sha256 of the source file, hex>/
//!   manifest.json
//!   stems/<role>.flac        (or the provider's file as-is when it is not WAV, e.g. stems/<role>.mp3)
//!   beats.json  bars.json    (pipeline/ format, see `legacy`)
//! ```
//!
//! Stems are stored as the provider produced them (lossless), NOT shifted: the alignment shift is recorded in
//! `manifest.alignment.shift_frames` and applied when a session opens (that also works for lossy stems).
//!
//! Temporary files and folders are named `<name>.tmp-<pid>-<n>`; an entry whose manifest cannot be read is
//! moved aside to `<key>.kapot-<unix time>` by an import (never deleted: it may be from a newer Maatwerk).

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, bail};
use mw_core::mixer::stem_variant;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// `manifest.format`.
pub const MANIFEST_FORMAT: &str = "maatwerk-analysis";
/// Current manifest version.
pub const MANIFEST_VERSION: u32 = 1;
/// File name of the canonical audio in a cache entry: the decoded original, or the stem sum of a stem folder.
pub const CANONICAL_FILE: &str = "canonical.flac";
/// Environment variable overriding the cache root (the workstation keeps it on scratch).
pub const CACHE_ENV: &str = "MAATWERK_CACHE_DIR";

/// Cache root: `$MAATWERK_CACHE_DIR` if set, else the platform cache dir + `maatwerk`
/// (`~/.cache/maatwerk` on Linux).
pub fn cache_root() -> anyhow::Result<PathBuf> {
    if let Some(p) = std::env::var_os(CACHE_ENV).filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    let base = directories::BaseDirs::new().context("Kan de cachemap van dit systeem niet bepalen")?;
    Ok(base.cache_dir().join("maatwerk"))
}

/// Lower-case hex.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(DIGITS[usize::from(b >> 4)] as char);
        s.push(DIGITS[usize::from(b & 15)] as char);
    }
    s
}

/// sha256 of a file's bytes (hex), streaming.
pub fn sha256_file(path: &Path) -> anyhow::Result<String> {
    let mut f = fs::File::open(path).with_context(|| format!("Kan {} niet lezen", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f
            .read(&mut buf)
            .with_context(|| format!("Kan {} niet lezen", path.display()))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

/// f32 sample → i16 (round, clamp).
pub fn f32_to_i16(s: f32) -> i16 {
    (s * 32768.0).round().clamp(-32768.0, 32767.0) as i16
}

/// Short job key: sha256 over the given parts (DESIGN §6.4: provider id, version, params, input hashes).
pub fn job_key(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update((p.len() as u64).to_le_bytes());
        h.update(p.as_bytes());
    }
    hex(&h.finalize())[..16].to_owned()
}

/// `true` for a hex sha256 (either case).
pub fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Rejects absolute paths and `..`: manifest paths must stay inside the cache entry.
pub fn safe_relative(p: &str) -> anyhow::Result<PathBuf> {
    let path = Path::new(p);
    if p.is_empty()
        || !path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    {
        bail!("Ongeldig pad in manifest.json: '{p}'");
    }
    Ok(path.to_path_buf())
}

/// Write `bytes` to `path` atomically: a unique temp file next to it, fsync, rename (the temp file is removed
/// on failure). Creates the folder if needed. The one atomic writer of the app for small files (cache entries,
/// settings, keymap, EQ presets); projects have their own in `project_io` (backup, permissions).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir).with_context(|| format!("Kan {} niet maken", dir.display()))?;
    }
    let tmp = tmp_path(path);
    let written = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        rename_retry(&tmp, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written.with_context(|| format!("Kan {} niet schrijven", path.display()))
}

/// `fs::rename`, retried on Windows while something briefly holds the target open (a virus scanner or the search
/// indexer: `PermissionDenied`), at most 5 tries with 50, 100, 150, 200 ms between them. Elsewhere one rename.
pub fn rename_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    retry_denied(cfg!(windows), || fs::rename(from, to))
}

/// Runs `f` until it succeeds or fails otherwise than `PermissionDenied` (at most 5 tries; only with `retry`).
fn retry_denied(retry: bool, mut f: impl FnMut() -> std::io::Result<()>) -> std::io::Result<()> {
    const TRIES: u64 = 5;
    let mut n = 1;
    loop {
        match f() {
            Err(e) if retry && n < TRIES && e.kind() == std::io::ErrorKind::PermissionDenied => {
                std::thread::sleep(std::time::Duration::from_millis(50 * n));
                n += 1;
            }
            r => return r,
        }
    }
}

/// A unique temp name next to `path`: `<path>.tmp-<pid>-<n>` (so two writers never share a temp file).
pub fn tmp_path(path: &Path) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let mut s = path.as_os_str().to_owned();
    s.push(format!(
        ".tmp-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    PathBuf::from(s)
}

/// `true` for a name made by [`tmp_path`] (or an older `*.tmp`).
pub fn is_tmp_name(name: &str) -> bool {
    name.ends_with(".tmp") || name.contains(".tmp-")
}

/// Move the entry folder `<root>/<key>` aside to `<root>/<key>.kapot-<unix time>`; returns the new path.
pub fn move_aside(root: &Path, key: &str) -> anyhow::Result<PathBuf> {
    let secs = web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let from = root.join(key);
    let mut to = root.join(format!("{key}.kapot-{secs}"));
    let mut n = 1;
    while to.exists() {
        to = root.join(format!("{key}.kapot-{secs}-{n}"));
        n += 1;
    }
    fs::rename(&from, &to).with_context(|| {
        format!(
            "Kan de onleesbare analysecache {} niet opzijzetten",
            from.display()
        )
    })?;
    Ok(to)
}

// ------------------------------------------------------------------------------------------- manifest

fn default_format() -> String {
    MANIFEST_FORMAT.to_owned()
}

/// What the cache entry is about.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceInfo {
    /// `single` (one audio file) or `stems_folder` (S3).
    pub kind: String,
    pub sha256: String,
    pub size: u64,
    /// File name when imported (informative).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// The decoded original (DESIGN §4.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanonicalInfo {
    pub sr: u32,
    pub frames: u64,
    pub decoder: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One stem file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StemEntry {
    /// Track role (`vocals`, `drums`, `bass`, `other`, or an extra like `guitar`).
    pub role: String,
    /// Path relative to the cache entry.
    pub path: String,
    /// sha256 of the stored file (verified when a cache folder is imported).
    pub sha256: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// The beat grid of the entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GridEntry {
    /// Grid file format: `pipeline` (`beats.json` from beats.py, `bars.json` from bars.py).
    pub format: String,
    /// `GridSource::Auto.provider` (`pipeline-bars` or `pipeline-beats`).
    pub provider: String,
    /// `GridSource::Auto.version`: the job key, so a different analysis is recognised as newer.
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beats: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bars: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One analysis job (DESIGN §6.4). Only what identifies the job; nothing reads more yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobEntry {
    pub provider: String,
    pub version: String,
    #[serde(default)]
    pub params: Value,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Outcome of the alignment check, as stored (`aligned`, `shift`, `rejected:<reason>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlignVerdict {
    #[serde(rename = "aligned")]
    Aligned,
    #[serde(rename = "shift")]
    Shift,
    #[serde(rename = "rejected:silent")]
    RejectedSilent,
    #[serde(rename = "rejected:too_short")]
    RejectedTooShort,
    #[serde(rename = "rejected:low_correlation")]
    RejectedLowCorrelation,
    #[serde(rename = "rejected:windows_disagree")]
    RejectedWindowsDisagree,
    #[serde(rename = "rejected:lag_too_large")]
    RejectedLagTooLarge,
    /// A verdict written by a newer Maatwerk: treated as "not trusted".
    #[serde(other)]
    Unknown,
}

impl AlignVerdict {
    /// `true` unless the check trusted the measurement.
    pub fn is_rejected(self) -> bool {
        !matches!(self, AlignVerdict::Aligned | AlignVerdict::Shift)
    }
}

impl From<&mw_audio::align::Verdict> for AlignVerdict {
    fn from(v: &mw_audio::align::Verdict) -> Self {
        use mw_audio::align::{Rejection, Verdict};
        match v {
            Verdict::Aligned => AlignVerdict::Aligned,
            Verdict::Shift => AlignVerdict::Shift,
            Verdict::Rejected(Rejection::Silent) => AlignVerdict::RejectedSilent,
            Verdict::Rejected(Rejection::TooShort) => AlignVerdict::RejectedTooShort,
            Verdict::Rejected(Rejection::LowCorrelation) => AlignVerdict::RejectedLowCorrelation,
            Verdict::Rejected(Rejection::WindowsDisagree) => AlignVerdict::RejectedWindowsDisagree,
            Verdict::Rejected(Rejection::LagTooLarge) => AlignVerdict::RejectedLagTooLarge,
        }
    }
}

/// Result of the alignment check (DESIGN §4.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlignmentEntry {
    /// Measured lag in frames at `sample_rate` (positive = stems late).
    pub lag_frames: i64,
    /// Shift applied when opening (`lag_frames` if trusted, else 0).
    pub shift_frames: i64,
    pub sample_rate: u32,
    /// Lowest normalized correlation over the windows.
    pub r: f64,
    /// Residual (original − stem sum) after the shift, dB relative to the original.
    pub residual_db: f64,
    pub verdict: AlignVerdict,
    /// Dutch summary.
    #[serde(default)]
    pub message: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// `manifest.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    #[serde(default = "default_format")]
    pub format: String,
    pub version: u32,
    pub source: SourceInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical: Option<CanonicalInfo>,
    /// Separation model, e.g. `htdemucs_ft`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stems_model: Option<String>,
    /// 0.7.0: the factor (0 < g ≤ 1) the separation applied to every stem file so none clips; absent = 1. Whoever
    /// plays or sums the stems undoes it. An invalid value is dropped when read ([`Manifest::from_json`]).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "any_number"
    )]
    pub stems_gain: Option<f64>,
    #[serde(default)]
    pub stems: Vec<StemEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid: Option<GridEntry>,
    #[serde(default)]
    pub jobs: BTreeMap<String, JobEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alignment: Option<AlignmentEntry>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Manifest {
    /// An empty manifest for a single audio file.
    pub fn new(sha256: &str, size: u64, name: &str) -> Self {
        Manifest {
            format: MANIFEST_FORMAT.to_owned(),
            version: MANIFEST_VERSION,
            source: SourceInfo {
                kind: "single".into(),
                sha256: sha256.to_owned(),
                size,
                name: name.to_owned(),
                extra: Map::new(),
            },
            canonical: None,
            stems_model: None,
            stems_gain: None,
            stems: Vec::new(),
            grid: None,
            jobs: BTreeMap::new(),
            alignment: None,
            extra: Map::new(),
        }
    }

    /// Parse and validate (format, version, key, stem hashes, paths). Hashes are lower-cased.
    pub fn from_json(s: &str) -> anyhow::Result<Manifest> {
        let mut m: Manifest = serde_json::from_str(s).context("manifest.json is ongeldig")?;
        if m.format != MANIFEST_FORMAT {
            bail!(
                "manifest.json is geen Maatwerk-analysemanifest (format '{}')",
                m.format
            );
        }
        if m.version == 0 || m.version > MANIFEST_VERSION {
            bail!(
                "manifest.json heeft versie {}; deze Maatwerk kent enkel versie {MANIFEST_VERSION}",
                m.version
            );
        }
        if !is_sha256_hex(&m.source.sha256) {
            bail!("manifest.json: ongeldige sha256 van de bron");
        }
        m.source.sha256.make_ascii_lowercase();
        for s in &mut m.stems {
            safe_relative(&s.path)?;
            if !is_sha256_hex(&s.sha256) {
                bail!("manifest.json: ongeldige sha256 voor {}", s.path);
            }
            s.sha256.make_ascii_lowercase();
        }
        if let Some(g) = &m.grid {
            for p in g.beats.iter().chain(g.bars.iter()) {
                safe_relative(p)?;
            }
        }
        if let Some(g) = m.stems_gain
            && valid_stems_gain(g).is_none()
        {
            tracing::warn!("manifest.json: stems_gain {g} genegeerd (moet tussen 0 en 1 liggen)");
            m.stems_gain = None;
        }
        Ok(m)
    }

    pub fn to_json(&self) -> String {
        let mut s = serde_json::to_string_pretty(self).expect("manifest serialization cannot fail");
        s.push('\n');
        s
    }

    /// Stems in track order (`ROLE_ORDER`: vocals, drums, bass, guitar, piano; other roles as listed; other last)
    /// (variants such as `vocals_dry` among them).
    pub fn stems_in_order(&self) -> Vec<&StemEntry> {
        let mut v: Vec<&StemEntry> = self.stems.iter().collect();
        // Stable: extras keep their order, between the separation roles and "other".
        v.sort_by_key(|s| crate::session::role_rank(&s.role));
        v
    }

    /// The stems that are tracks (and count in a sum of the stems): every stem but the variants
    /// ([`stem_variant`]: `vocals_dry`, `vocals_lead`, …).
    pub fn base_stems(&self) -> impl Iterator<Item = &StemEntry> {
        self.stems.iter().filter(|s| stem_variant(&s.role).is_none())
    }

    /// The stem of role `role`, if any.
    pub fn stem(&self, role: &str) -> Option<&StemEntry> {
        self.stems.iter().find(|s| s.role == role)
    }

    /// The stem gain to undo (1 without one).
    pub fn gain(&self) -> f64 {
        self.stems_gain.unwrap_or(1.0)
    }
}

/// A number, or `NaN` for any other value (so [`Manifest::from_json`] drops it with a log line instead of refusing
/// the whole manifest).
fn any_number<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    let v = Value::deserialize(d)?;
    Ok((!v.is_null()).then(|| v.as_f64().unwrap_or(f64::NAN)))
}

/// `Some(g)` for a usable stem gain (finite, 0 < g ≤ 1).
pub fn valid_stems_gain(g: f64) -> Option<f64> {
    (g.is_finite() && g > 0.0 && g <= 1.0).then_some(g)
}

/// A cache entry on disk.
#[derive(Debug, Clone)]
pub struct CacheEntry {
    pub dir: PathBuf,
    pub manifest: Manifest,
}

impl CacheEntry {
    /// Entry for `key` under `root`, if it has a readable manifest.
    pub fn load(root: &Path, key: &str) -> anyhow::Result<Option<CacheEntry>> {
        let dir = root.join(key);
        let mpath = dir.join("manifest.json");
        if !mpath.exists() {
            return Ok(None);
        }
        let text =
            fs::read_to_string(&mpath).with_context(|| format!("Kan {} niet lezen", mpath.display()))?;
        let manifest = Manifest::from_json(&text)
            .with_context(|| format!("Analysecache {} is beschadigd", dir.display()))?;
        if manifest.source.sha256 != key {
            bail!("Analysecache {} hoort bij een ander bestand", dir.display());
        }
        Ok(Some(CacheEntry { dir, manifest }))
    }

    pub fn save_manifest(&self) -> anyhow::Result<()> {
        write_atomic(
            &self.dir.join("manifest.json"),
            self.manifest.to_json().as_bytes(),
        )
    }

    /// Absolute path of a manifest-relative path.
    pub fn file(&self, rel: &str) -> anyhow::Result<PathBuf> {
        Ok(self.dir.join(safe_relative(rel)?))
    }

    /// `true` if the entry has [`CANONICAL_FILE`] and the manifest describes it.
    pub fn has_canonical(&self) -> bool {
        self.manifest.canonical.is_some() && self.dir.join(CANONICAL_FILE).is_file()
    }

    /// Writes [`CANONICAL_FILE`] (16-bit FLAC of `pcm`: interleaved stereo at
    /// [`CANONICAL_SR`](super::CANONICAL_SR)) and the manifest's `canonical` (with `extra`), then saves the
    /// manifest. The one writer for single files and stem folders.
    pub fn write_canonical(&mut self, pcm: &[f32], extra: Map<String, Value>) -> anyhow::Result<()> {
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("Kan cachemap {} niet maken", self.dir.display()))?;
        let ints: Vec<i32> = pcm.iter().map(|&s| i32::from(f32_to_i16(s))).collect();
        let sr = super::CANONICAL_SR;
        super::flac::write(&self.dir.join(CANONICAL_FILE), &ints, 2, 16, sr)?;
        self.manifest.canonical = Some(CanonicalInfo {
            sr,
            frames: (pcm.len() / 2) as u64,
            decoder: mw_audio::decode::DECODER_ID.to_owned(),
            extra,
        });
        self.save_manifest()
    }
}

// ------------------------------------------------------------------------------------------- size cap (LRU)

/// Default of the cache cap (`settings.toml` `cache_max_gb`): 10 GB, ±65 songs of ±150 MB (`fv4_sw`); a value the
/// user set stays (the file only holds what differs from the default).
pub const DEFAULT_MAX_GB: f64 = 10.0;
/// Empty file in an entry whose mtime says when its song was last opened.
const OPENED: &str = "opened";

/// Notes that the song of `<root>/<key>` was opened now (for [`evict_lru`]). Only for an existing entry.
pub fn mark_opened(root: &Path, key: &str) {
    let dir = root.join(key);
    if is_sha256_hex(key) && dir.join("manifest.json").is_file() {
        let _ = fs::File::options()
            .create(true)
            .append(true)
            .open(dir.join(OPENED))
            .and_then(|f| f.set_modified(std::time::SystemTime::now()));
    }
}

/// When an entry was last used: the later of its `opened` mark and its manifest (written by every job).
fn last_used(dir: &Path) -> std::time::SystemTime {
    [OPENED, "manifest.json"]
        .iter()
        .filter_map(|f| fs::metadata(dir.join(f)).and_then(|m| m.modified()).ok())
        .max()
        .unwrap_or(std::time::UNIX_EPOCH)
}

/// The LRU cap (DESIGN §6.4): while the entries under `root` take more than `max_bytes` together, removes the
/// least recently used one ([`mark_opened`], else the last job), never one whose key is in `keep` (the open
/// song, the running job's song). Only folders named like a key with a `manifest.json` count; nothing else under
/// `root` is touched. Returns the removed keys.
pub fn evict_lru(root: &Path, max_bytes: u64, keep: &[&str]) -> Vec<String> {
    let Ok(rd) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut entries: Vec<(std::time::SystemTime, String, u64)> = rd
        .flatten()
        .filter_map(|e| {
            let key = e.file_name().into_string().ok()?;
            let dir = root.join(&key);
            (is_sha256_hex(&key) && dir.join("manifest.json").is_file())
                .then(|| (last_used(&dir), key, super::setup::dir_size(&dir)))
        })
        .collect();
    let mut total: u64 = entries.iter().map(|e| e.2).sum();
    entries.sort();
    let mut removed = Vec::new();
    for (_, key, size) in entries {
        if total <= max_bytes {
            break;
        }
        if keep.iter().any(|k| k.eq_ignore_ascii_case(&key)) {
            continue;
        }
        match fs::remove_dir_all(root.join(&key)) {
            Ok(()) => {
                tracing::info!("analysecache: {key} verwijderd (limiet {max_bytes} bytes)");
                total = total.saturating_sub(size);
                removed.push(key);
            }
            Err(e) => tracing::warn!("analysecache: {key} kon niet verwijderd worden: {e}"),
        }
    }
    removed
}

/// `cache_max_gb` in bytes (GB = 10⁹ bytes).
pub fn gb_to_bytes(gb: f64) -> u64 {
    (gb.max(0.0) * 1e9) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cache_cap_removes_the_least_recently_used_entries() {
        let d = crate::ui::test_support::temp_dir("lru");
        let root = d.path();
        let key = |n: u8| format!("{n:02x}").repeat(32);
        let now = std::time::SystemTime::now();
        // Five entries of 1000 bytes, used 50, 40, 30, 20 and 10 minutes ago.
        for n in 0..5u8 {
            let dir = root.join(key(n));
            fs::create_dir_all(dir.join("stems")).unwrap();
            fs::write(dir.join("manifest.json"), "{}").unwrap();
            fs::write(dir.join("stems/x.flac"), vec![0u8; 998]).unwrap();
            let t = now - std::time::Duration::from_secs(60 * (50 - 10 * u64::from(n)));
            fs::File::options()
                .write(true)
                .open(dir.join("manifest.json"))
                .unwrap()
                .set_modified(t)
                .unwrap();
        }
        // Not entries: never touched, not counted.
        fs::create_dir_all(root.join("geen-sleutel")).unwrap();
        fs::write(root.join("geen-sleutel/groot.bin"), vec![0u8; 10_000]).unwrap();
        fs::create_dir_all(root.join(key(9))).unwrap();
        // Entry 1 was opened just now: it is the most recent one.
        mark_opened(root, &key(1));
        assert!(evict_lru(root, 5000, &[]).is_empty(), "under the cap");
        // Down to 3000 bytes: entry 0 is kept (the open song), then 2 and 3 (oldest) go, 4 and 1 stay.
        let removed = evict_lru(root, 3000, &[&key(0)]);
        assert_eq!(removed, [key(2), key(3)]);
        for (n, there) in [(0, true), (1, true), (2, false), (3, false), (4, true)] {
            assert_eq!(root.join(key(n)).exists(), there, "entry {n}");
        }
        assert!(root.join("geen-sleutel/groot.bin").exists() && root.join(key(9)).exists());
        // mark_opened never makes an entry.
        mark_opened(root, &key(7));
        assert!(!root.join(key(7)).exists());
        assert_eq!(gb_to_bytes(DEFAULT_MAX_GB), 10_000_000_000);
    }

    #[test]
    fn hex_and_job_key() {
        assert_eq!(hex(&[0x00, 0xab, 0x7f]), "00ab7f");
        assert_eq!(job_key(&["a", "bc"]).len(), 16);
        assert_ne!(job_key(&["ab", "c"]), job_key(&["a", "bc"]));
    }

    #[test]
    fn write_atomic_creates_the_folder_and_cleans_up() {
        let d = crate::ui::test_support::temp_dir("cache");
        let path = d.path().join("a/b/x.json");
        write_atomic(&path, b"1").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"1");
        // A failed rename (the target is a folder) leaves no temp file.
        let folder = d.path().join("a/b/map");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("f"), "x").unwrap();
        assert!(write_atomic(&folder, b"2").is_err());
        let mut names: Vec<_> = fs::read_dir(d.path().join("a/b"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["map", "x.json"]);
    }

    /// Review 4a C8: a rename that Windows refuses for a moment (a scanner holds the file) is tried again.
    #[test]
    fn denied_renames_are_retried_only_where_asked() {
        use std::io::{Error, ErrorKind};
        let run = |retry: bool, fails: u32, kind: ErrorKind| {
            let mut calls = 0;
            let r = retry_denied(retry, || {
                calls += 1;
                if calls <= fails {
                    Err(Error::from(kind))
                } else {
                    Ok(())
                }
            });
            (r.is_ok(), calls)
        };
        assert_eq!(run(true, 2, ErrorKind::PermissionDenied), (true, 3));
        assert_eq!(
            run(true, 9, ErrorKind::PermissionDenied),
            (false, 5),
            "gives up after 5 tries"
        );
        assert_eq!(
            run(true, 1, ErrorKind::NotFound),
            (false, 1),
            "other errors at once"
        );
        assert_eq!(
            run(false, 1, ErrorKind::PermissionDenied),
            (false, 1),
            "Linux: one rename"
        );
        let d = crate::ui::test_support::temp_dir("rename-retry");
        fs::write(d.path().join("a"), "1").unwrap();
        rename_retry(&d.path().join("a"), &d.path().join("b")).unwrap();
        assert_eq!(fs::read_to_string(d.path().join("b")).unwrap(), "1");
    }

    #[test]
    fn relative_paths_are_checked() {
        assert!(safe_relative("stems/vocals.flac").is_ok());
        assert!(safe_relative("../x").is_err());
        assert!(safe_relative("/etc/passwd").is_err());
        assert!(safe_relative("a/../../b").is_err());
        assert!(safe_relative("").is_err());
    }

    #[test]
    fn manifest_round_trip_keeps_unknown_fields() {
        let key = "a".repeat(64);
        let mut m = Manifest::new(&key, 12, "x.mp3");
        m.extra.insert("future".into(), Value::from(3));
        let back = Manifest::from_json(&m.to_json()).unwrap();
        assert_eq!(back, m);
        let bad = m.to_json().replace("maatwerk-analysis", "iets-anders");
        assert!(Manifest::from_json(&bad).is_err());
        let newer = m.to_json().replace("\"version\": 1", "\"version\": 7");
        assert!(
            Manifest::from_json(&newer)
                .unwrap_err()
                .to_string()
                .contains("versie 7")
        );
    }

    #[test]
    fn stems_order() {
        let mut m = Manifest::new(&"b".repeat(64), 1, "");
        for r in [
            "vocals_dry",
            "guitar",
            "kv-keys",
            "other",
            "vocals",
            "piano",
            "bass",
            "drums",
            "vocals_lead",
        ] {
            m.stems.push(StemEntry {
                role: r.into(),
                path: format!("stems/{r}.flac"),
                sha256: String::new(),
                extra: Map::new(),
            });
        }
        let roles: Vec<&str> = m.stems_in_order().iter().map(|s| s.role.as_str()).collect();
        assert_eq!(
            roles,
            [
                "vocals",
                "drums",
                "bass",
                "guitar",
                "piano",
                "vocals_dry",
                "kv-keys",
                "vocals_lead",
                "other"
            ]
        );
        let base: Vec<&str> = m.base_stems().map(|s| s.role.as_str()).collect();
        assert_eq!(
            base,
            ["guitar", "kv-keys", "other", "vocals", "piano", "bass", "drums"]
        );
        assert_eq!(m.stem("vocals_dry").unwrap().path, "stems/vocals_dry.flac");
    }

    /// 0.7.0: `stems_gain` (0 < g ≤ 1) round-trips; anything else is dropped when read (1 = no gain).
    #[test]
    fn the_stem_gain_is_validated() {
        let mut m = Manifest::new(&"c".repeat(64), 1, "");
        assert_eq!(m.gain(), 1.0);
        assert!(!m.to_json().contains("stems_gain"), "absent when none");
        m.stems_gain = Some(0.72);
        let back = Manifest::from_json(&m.to_json()).unwrap();
        assert_eq!((back.stems_gain, back.gain()), (Some(0.72), 0.72));
        for bad in ["0", "-0.5", "1.5", "\"x\"", "null"] {
            let text = m.to_json().replace("0.72", bad);
            let back = Manifest::from_json(&text).unwrap();
            assert_eq!(back.stems_gain, None, "{bad}");
        }
        assert_eq!(valid_stems_gain(1.0), Some(1.0));
        assert_eq!(valid_stems_gain(f64::NAN), None);
    }

    #[test]
    fn hashes_are_lower_cased_and_checked() {
        let key = "ab".repeat(32);
        let mut m = Manifest::new(&key.to_uppercase(), 1, "");
        m.stems.push(StemEntry {
            role: "vocals".into(),
            path: "stems/vocals.flac".into(),
            sha256: "CD".repeat(32),
            extra: Map::new(),
        });
        let back = Manifest::from_json(&m.to_json()).unwrap();
        assert_eq!(back.source.sha256, key);
        assert_eq!(back.stems[0].sha256, "cd".repeat(32));
        m.stems[0].sha256 = "xyz".into();
        let e = Manifest::from_json(&m.to_json()).unwrap_err().to_string();
        assert!(e.contains("stems/vocals.flac"), "{e}");
    }

    #[test]
    fn verdict_serde_keeps_the_old_strings() {
        for (v, s) in [
            (AlignVerdict::Shift, "\"shift\""),
            (AlignVerdict::RejectedLagTooLarge, "\"rejected:lag_too_large\""),
        ] {
            assert_eq!(serde_json::to_string(&v).unwrap(), s);
            assert_eq!(serde_json::from_str::<AlignVerdict>(s).unwrap(), v);
        }
        let future: AlignVerdict = serde_json::from_str("\"rejected:iets_nieuws\"").unwrap();
        assert_eq!(future, AlignVerdict::Unknown);
        assert!(future.is_rejected() && !AlignVerdict::Aligned.is_rejected());
    }

    #[test]
    fn temp_names_are_unique_and_recognised() {
        let p = Path::new("/x/manifest.json");
        let (a, b) = (tmp_path(p), tmp_path(p));
        assert_ne!(a, b);
        for t in [&a, &b] {
            assert!(is_tmp_name(&t.file_name().unwrap().to_string_lossy()));
        }
        assert!(!is_tmp_name("manifest.json") && !is_tmp_name("stems"));
    }
}
