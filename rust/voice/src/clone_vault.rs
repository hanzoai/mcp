//! Content-addressed pure-Rust zero-shot voice clone profile vault.
//!
//! Stores consent-verified, studio-preprocessed speaker profiles under
//! `~/.hanzo/voices/clones/` (or a custom root) with atomic temp-file writes,
//! canonical `48 kHz` (`LuxTTS`, Apache-2.0) and `24 kHz` (`Qwen3-TTS`, Apache-2.0)
//! WAV references, deterministic content-addressed IDs, acoustic speaker fingerprints,
//! and volatile zeroize-before-unlink privacy deletion.

pub mod dsp;
pub mod fingerprint;
#[cfg(test)]
mod tests;

use std::{
    fs::{self, OpenOptions},
    io::{Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{bail, Context, Result};

use crate::hear::wav_pcm16;

pub use dsp::{
    decode_wav_with_clip_ratio, estimate_noise_and_snr, extract_speaker_fingerprint,
    linear_to_dbfs, normalize_loudness_c1, preprocess_pcm16_le, preprocess_pcm_f32,
    preprocess_wav, resample_polyphase, rms_level, speaker_similarity, true_peak_linear,
    PreparedReference, SpeakerFingerprint, AUTO_CROP_TRIGGER_SECS, AUTO_CROP_WINDOW_SECS,
    DENOISE_TRIGGER_DBFS, EDGE_FADE_MS, LUXTTS_SAMPLE_RATE, MAX_CLIPPING_RATIO,
    MAX_INPUT_SAMPLE_RATE, MIN_ACTIVE_SPEECH_SECS, MIN_INPUT_SAMPLE_RATE, MIN_NON_SILENT_RMS,
    MIN_SPEECH_SNR_DB, OPTIMAL_MAX_SECS, OPTIMAL_MIN_SECS, QWEN3_TTS_SAMPLE_RATE, TARGET_RMS_DBFS,
    TRUE_PEAK_CEILING_DBFS,
};

/// Default permissive Apache-2.0 backends compatible with vault reference clips.
pub const DEFAULT_COMPATIBLE_BACKENDS: [&str; 2] = ["luxtts", "qwen3-tts"];

static ATOMIC_TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Enrollment metadata and mandatory consent attestation for creating a clone profile.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EnrollOptions {
    /// Human-readable voice profile name (unique per vault, case-insensitive).
    pub name: String,
    /// Explicit speaker consent flag — MUST be `true` or enrollment is refused.
    pub consent_confirmed: bool,
    /// Optional verbatim transcript of the reference clip (used by zero-shot TTS prompts).
    #[serde(default)]
    pub transcript: Option<String>,
}

impl EnrollOptions {
    /// Creates an enrollment request with explicit speaker consent recorded.
    pub fn consented(name: impl Into<String>) -> Self {
        EnrollOptions {
            name: name.into(),
            consent_confirmed: true,
            transcript: None,
        }
    }

    /// Attaches a verbatim transcript to the enrollment options.
    pub fn with_transcript(mut self, transcript: impl Into<String>) -> Self {
        let t = transcript.into();
        let trimmed = t.trim();
        self.transcript = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
        self
    }
}

/// Persisted JSON manifest (`profile.json`) for a voice clone profile.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct VoiceCloneProfile {
    /// Deterministic content-addressed ID (`vc_<16-hex-sha256>`).
    pub id: String,
    /// Human-readable profile name.
    pub name: String,
    /// Full lowercase hex SHA-256 of the canonical 48 kHz WAV payload.
    pub sha256: String,
    /// UNIX creation timestamp (seconds).
    pub created_at_unix: u64,
    /// Explicit speaker consent attestation (always `true` for enrolled profiles).
    pub consent_recorded: bool,
    /// Prepared reference duration (seconds).
    pub duration_secs: f32,
    /// Post-denoise estimated speech SNR (dB).
    pub snr_db: f32,
    /// Median fundamental pitch F0 (Hz).
    pub f0_hz: f32,
    /// Compact acoustic speaker fingerprint.
    pub fingerprint: SpeakerFingerprint,
    /// Canonical 48 kHz mono studio reference WAV path (`LuxTTS`).
    pub wav_48k_path: PathBuf,
    /// Canonical 24 kHz mono studio reference WAV path (`Qwen3-TTS`).
    pub wav_24k_path: PathBuf,
    /// Compatible Apache-2.0 / MIT voice cloning TTS backends.
    pub compatible_backends: Vec<String>,
    /// Optional verbatim transcript associated with the reference clip.
    #[serde(default)]
    pub transcript: Option<String>,
    /// Whether `SpectralDenoiser` (Balanced) was engaged during preprocessing.
    #[serde(default)]
    pub denoised: bool,
    /// Net SNR improvement achieved by denoising (dB).
    #[serde(default)]
    pub snr_gain_db: f32,
    /// Final normalized RMS loudness (dBFS).
    #[serde(default)]
    pub rms_dbfs: f32,
    /// Final 4x oversampled true peak (dBFS).
    #[serde(default)]
    pub true_peak_dbfs: f32,
    /// Whether long input (`> 12 s`) was automatically cropped to its cleanest `6.0 s` window.
    #[serde(default)]
    pub auto_cropped: bool,
}

/// Content-addressed local storage vault for consent-verified voice clone profiles.
#[derive(Clone, Debug)]
pub struct VoiceCloneVault {
    root: PathBuf,
}

impl VoiceCloneVault {
    /// Returns the default local vault root (`~/.hanzo/voices/clones`).
    pub fn default_root() -> Result<PathBuf> {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .context("cannot determine home directory for ~/.hanzo/voices/clones")?;
        Ok(home.join(".hanzo").join("voices").join("clones"))
    }

    /// Opens (and initializes if needed) the default local vault (`~/.hanzo/voices/clones`).
    pub fn open_default() -> Result<Self> {
        Self::open(Self::default_root()?)
    }

    /// Opens (and initializes if needed) a voice clone vault at `root`.
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(&root)
            .with_context(|| format!("cannot initialize voice clone vault at {}", root.display()))?;
        Ok(VoiceCloneVault { root })
    }

    /// Returns the filesystem root directory of this vault.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Enrolls a speaker reference clip from raw WAV bytes (`8–48 kHz`, mono or stereo).
    pub fn enroll_from_wav(
        &self,
        wav_bytes: &[u8],
        opts: EnrollOptions,
    ) -> Result<VoiceCloneProfile> {
        validate_enroll_options(&opts)?;
        let prepared = preprocess_wav(wav_bytes)?;
        self.persist_prepared(prepared, opts)
    }

    /// Enrolls a speaker reference clip from a WAV file path on disk.
    pub fn enroll_from_wav_file(
        &self,
        path: &Path,
        opts: EnrollOptions,
    ) -> Result<VoiceCloneProfile> {
        validate_enroll_options(&opts)?;
        let bytes = fs::read(path)
            .with_context(|| format!("cannot read reference WAV {}", path.display()))?;
        self.enroll_from_wav(&bytes, opts)
    }

    /// Enrolls a speaker reference clip from interleaved `f32` PCM (`8–48 kHz`, mono/stereo).
    pub fn enroll_from_pcm(
        &self,
        samples: &[f32],
        sample_rate: u32,
        channels: u16,
        opts: EnrollOptions,
    ) -> Result<VoiceCloneProfile> {
        validate_enroll_options(&opts)?;
        let prepared = preprocess_pcm_f32(samples, sample_rate, channels)?;
        self.persist_prepared(prepared, opts)
    }

    /// Enrolls a speaker reference clip from interleaved `PCM16 LE` bytes (`8–48 kHz`, mono/stereo).
    pub fn enroll_from_pcm16_le(
        &self,
        pcm16_le: &[u8],
        sample_rate: u32,
        channels: u16,
        opts: EnrollOptions,
    ) -> Result<VoiceCloneProfile> {
        validate_enroll_options(&opts)?;
        let prepared = preprocess_pcm16_le(pcm16_le, sample_rate, channels)?;
        self.persist_prepared(prepared, opts)
    }

    /// Lists all valid enrolled voice clone profiles sorted deterministically by `(created_at_unix, id)`.
    pub fn list_profiles(&self) -> Result<Vec<VoiceCloneProfile>> {
        if !self.root.exists() {
            return Ok(Vec::new());
        }
        let mut profiles = Vec::new();
        for entry in fs::read_dir(&self.root)
            .with_context(|| format!("cannot read voice clone vault {}", self.root.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let manifest = path.join("profile.json");
            if !manifest.is_file() {
                continue;
            }
            let raw = fs::read_to_string(&manifest)
                .with_context(|| format!("cannot read {}", manifest.display()))?;
            let profile: VoiceCloneProfile = serde_json::from_str(&raw)
                .with_context(|| format!("corrupt profile manifest {}", manifest.display()))?;
            profiles.push(profile);
        }
        profiles.sort_by(|a, b| {
            a.created_at_unix
                .cmp(&b.created_at_unix)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(profiles)
    }

    /// Retrieves a profile by exact content-addressed `id` or case-insensitive `name`.
    pub fn get_profile(&self, name_or_id: &str) -> Result<Option<VoiceCloneProfile>> {
        let key = name_or_id.trim();
        if key.is_empty() {
            return Ok(None);
        }
        // Fast direct lookup by content-addressed ID directory.
        let direct = self.root.join(key).join("profile.json");
        if direct.is_file() {
            let raw = fs::read_to_string(&direct)
                .with_context(|| format!("cannot read {}", direct.display()))?;
            let profile: VoiceCloneProfile = serde_json::from_str(&raw)
                .with_context(|| format!("corrupt profile manifest {}", direct.display()))?;
            return Ok(Some(profile));
        }
        let needle = key.to_ascii_lowercase();
        for profile in self.list_profiles()? {
            if profile.id == key || profile.name.to_ascii_lowercase() == needle {
                return Ok(Some(profile));
            }
        }
        Ok(None)
    }

    /// Resolves the canonical studio WAV path for `name_or_id` at `target_sample_rate`
    /// (`48_000 Hz` for `LuxTTS`, `24_000 Hz` for `Qwen3-TTS`).
    pub fn resolve_reference_wav(
        &self,
        name_or_id: &str,
        target_sample_rate: u32,
    ) -> Result<PathBuf> {
        if !(8_000..=96_000).contains(&target_sample_rate) {
            bail!("unsupported target sample rate: {target_sample_rate} Hz");
        }
        let profile = self
            .get_profile(name_or_id)?
            .with_context(|| format!("voice clone profile not found: {name_or_id}"))?;
        if !profile.consent_recorded {
            bail!(
                "refusing voice clone profile `{}`: explicit speaker consent is not recorded",
                profile.id
            );
        }
        let path = if target_sample_rate <= QWEN3_TTS_SAMPLE_RATE {
            profile.wav_24k_path
        } else {
            profile.wav_48k_path
        };
        if !path.is_file() {
            bail!(
                "voice clone reference WAV missing on disk for `{}`: {}",
                profile.id,
                path.display()
            );
        }
        Ok(path)
    }

    /// Deletes a voice clone profile by name or ID, volatile-zeroizing all WAV bytes
    /// on disk before unlinking for speaker privacy.
    pub fn delete_profile(&self, name_or_id: &str) -> Result<bool> {
        let Some(profile) = self.get_profile(name_or_id)? else {
            return Ok(false);
        };
        let profile_dir = self.root.join(&profile.id);
        let manifest_path = profile_dir.join("profile.json");

        for wav in [&profile.wav_48k_path, &profile.wav_24k_path] {
            if wav.is_file() {
                volatile_zeroize_and_remove(wav)?;
            }
        }
        if manifest_path.is_file() {
            volatile_zeroize_and_remove(&manifest_path)?;
        }
        if profile_dir.is_dir() {
            fs::remove_dir_all(&profile_dir)
                .with_context(|| format!("cannot remove profile dir {}", profile_dir.display()))?;
        }
        Ok(true)
    }

    /// Computes cosine similarity in `[-1.0, 1.0]` between two speaker fingerprints.
    pub fn speaker_similarity(a: &SpeakerFingerprint, b: &SpeakerFingerprint) -> f32 {
        dsp::speaker_similarity(a, b)
    }

    /// Finds enrolled profiles matching `fingerprint` at or above `min_similarity`.
    pub fn find_similar_profiles(
        &self,
        fingerprint: &SpeakerFingerprint,
        min_similarity: f32,
    ) -> Result<Vec<(VoiceCloneProfile, f32)>> {
        let mut hits: Vec<(VoiceCloneProfile, f32)> = self
            .list_profiles()?
            .into_iter()
            .filter_map(|p| {
                let sim = dsp::speaker_similarity(&p.fingerprint, fingerprint);
                (sim >= min_similarity).then_some((p, sim))
            })
            .collect();
        hits.sort_by(|a, b| b.1.total_cmp(&a.1));
        Ok(hits)
    }

    fn persist_prepared(
        &self,
        prep: PreparedReference,
        opts: EnrollOptions,
    ) -> Result<VoiceCloneProfile> {
        let name = opts.name.trim().to_string();
        let wav_48k_bytes = wav_pcm16(&prep.samples_48k, LUXTTS_SAMPLE_RATE);
        let wav_24k_bytes = wav_pcm16(&prep.samples_24k, QWEN3_TTS_SAMPLE_RATE);
        let sha256 = sha256_hex(&wav_48k_bytes);
        let id = format!("vc_{}", &sha256[..16]);

        // Prevent ambiguous duplicate profile names pointing to distinct voice IDs.
        let lower_name = name.to_ascii_lowercase();
        for existing in self.list_profiles()? {
            if existing.id != id && existing.name.to_ascii_lowercase() == lower_name {
                bail!(
                    "voice clone profile name `{name}` is already assigned to `{}`",
                    existing.id
                );
            }
        }

        let dir = self.root.join(&id);
        fs::create_dir_all(&dir)
            .with_context(|| format!("cannot create profile directory {}", dir.display()))?;
        let wav_48k_path = dir.join("ref_48k.wav");
        let wav_24k_path = dir.join("ref_24k.wav");
        let manifest_path = dir.join("profile.json");

        // Content-addressed deduplication: reuse existing identical WAVs & timestamp if present.
        let created_at_unix = if manifest_path.is_file() {
            fs::read_to_string(&manifest_path)
                .ok()
                .and_then(|s| serde_json::from_str::<VoiceCloneProfile>(&s).ok())
                .map(|p| p.created_at_unix)
                .unwrap_or_else(unix_now_secs)
        } else {
            unix_now_secs()
        };

        if !wav_48k_path.is_file() {
            atomic_write(&wav_48k_path, &wav_48k_bytes)?;
        }
        if !wav_24k_path.is_file() {
            atomic_write(&wav_24k_path, &wav_24k_bytes)?;
        }

        let profile = VoiceCloneProfile {
            id,
            name,
            sha256,
            created_at_unix,
            consent_recorded: true,
            duration_secs: prep.duration_secs,
            snr_db: prep.post_snr_db,
            f0_hz: prep.fingerprint.f0_median_hz,
            fingerprint: prep.fingerprint,
            wav_48k_path,
            wav_24k_path,
            compatible_backends: DEFAULT_COMPATIBLE_BACKENDS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            transcript: opts.transcript,
            denoised: prep.denoised,
            snr_gain_db: prep.snr_gain_db,
            rms_dbfs: prep.rms_dbfs,
            true_peak_dbfs: prep.true_peak_dbfs,
            auto_cropped: prep.auto_cropped,
        };

        let json = serde_json::to_vec_pretty(&profile)?;
        atomic_write(&manifest_path, &json)?;
        Ok(profile)
    }
}

fn validate_enroll_options(opts: &EnrollOptions) -> Result<()> {
    if !opts.consent_confirmed {
        bail!("voice cloning refused: explicit speaker consent is required (consent_confirmed=true)");
    }
    let name = opts.name.trim();
    if name.is_empty() {
        bail!("voice clone profile name cannot be empty");
    }
    if name.len() > 128 {
        bail!("voice clone profile name exceeds 128 characters");
    }
    if name.contains('/') || name.contains('\\') || name.contains("..") || name.contains('\0') {
        bail!("voice clone profile name contains invalid path characters");
    }
    Ok(())
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn atomic_write(target: &Path, bytes: &[u8]) -> Result<()> {
    let parent = target
        .parent()
        .context("atomic write target has no parent directory")?;
    fs::create_dir_all(parent)?;
    let stem = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("blob");
    let seq = ATOMIC_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{stem}.tmp.{}.{seq}", std::process::id()));
    let write_res = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp)
            .with_context(|| format!("cannot create temp file {}", tmp.display()))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    fs::rename(&tmp, target)
        .with_context(|| format!("atomic rename {} -> {}", tmp.display(), target.display()))?;
    Ok(())
}

/// Overwrites every byte of `path` with volatile zeroes and flushes to storage in place.
pub fn volatile_zeroize_file_in_place(path: &Path) -> Result<u64> {
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .with_context(|| format!("cannot open {} for volatile zeroize", path.display()))?;
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(0))?;
    let mut buf = vec![0xAAu8; (len as usize).clamp(1, 65_536)];
    // Volatile zero-fill ensures the compiler never elides clearing the scrub buffer.
    for slot in &mut buf {
        // SAFETY: `slot` is a valid, aligned, uniquely borrowed mutable byte reference.
        unsafe { std::ptr::write_volatile(slot, 0u8) };
    }
    let mut remaining = len as usize;
    while remaining > 0 {
        let chunk = remaining.min(buf.len());
        file.write_all(&buf[..chunk])?;
        remaining -= chunk;
    }
    file.sync_all()?;
    Ok(len)
}

/// Volatile-zeroizes a file in place, flushes to storage, and unlinks it.
pub fn volatile_zeroize_and_remove(path: &Path) -> Result<()> {
    volatile_zeroize_file_in_place(path)?;
    fs::remove_file(path)
        .with_context(|| format!("cannot unlink zeroized file {}", path.display()))?;
    Ok(())
}

/// Pure-Rust FIPS 180-4 SHA-256 returning a 64-character lowercase hex digest.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in padded.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[4 * i..4 * i + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (dst, add) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *dst = dst.wrapping_add(add);
        }
    }

    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for word in h {
        for shift in (0..8).rev() {
            out.push(HEX[((word >> (shift * 4)) & 0xF) as usize] as char);
        }
    }
    out
}
