//! Runs installed voice packs through sherpa-onnx.

use std::sync::Mutex;

use anyhow::{anyhow, Context, Result};
use sherpa_onnx::{GenerationConfig, OfflineTts, OfflineTtsConfig};

use super::{installed_pack, pack_dir, parse_voice_id, Family, InstalledPack, Voice};

/// Keeps the most recently used model loaded; switching voices within a pack
/// is free, switching packs reloads (about a second).
#[derive(Default)]
pub struct LocalEngine {
    loaded: Mutex<Option<(String, OfflineTts)>>,
}

impl LocalEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// Speaks `text` with `voice_id` (`<pack>#<speaker>`). Returns mono samples
    /// and their sample rate. Blocking: run it on a blocking thread.
    pub fn synthesize(&self, voice_id: &str, text: &str, speed: f32) -> Result<(Vec<f32>, u32)> {
        let (pack_id, speaker) =
            parse_voice_id(voice_id).ok_or_else(|| anyhow!("Pick an offline voice first"))?;
        let pack = installed_pack(pack_id)
            .with_context(|| format!("The voice pack {pack_id} isn't installed"))?;
        let voice = pack
            .voices
            .iter()
            .find(|v| v.speaker == speaker)
            .with_context(|| format!("{pack_id} has no speaker {speaker}"))?;

        let key = model_key(&pack, voice);
        let mut loaded = self.loaded.lock().unwrap_or_else(|e| e.into_inner());
        if loaded.as_ref().is_none_or(|(k, _)| *k != key) {
            // Drop the old model first so two never sit in memory together.
            *loaded = None;
            let config = model_config(&pack, voice);
            let tts = OfflineTts::create(&config)
                .with_context(|| format!("Couldn't load the voice {}", voice.label()))?;
            *loaded = Some((key, tts));
        }
        let (_, tts) = loaded.as_ref().expect("loaded above");

        let generation = GenerationConfig {
            sid: speaker,
            speed: speed.clamp(0.5, 3.0),
            ..Default::default()
        };
        let audio = tts
            .generate_with_config(text, &generation, None::<fn(&[f32], f32) -> bool>)
            .ok_or_else(|| anyhow!("Speech synthesis failed"))?;
        Ok((audio.samples().to_vec(), audio.sample_rate() as u32))
    }
}

/// Kokoro needs a different setup per language; Piper one per pack.
fn model_key(pack: &InstalledPack, voice: &Voice) -> String {
    match pack.pack.family {
        Family::Piper => pack.pack.id.clone(),
        Family::Kokoro => format!("{}#{}", pack.pack.id, kokoro_lang(voice).0),
    }
}

/// (espeak language, lexicon) for a Kokoro voice. English and Chinese read
/// from the bundled lexicons; the rest go through espeak-ng.
fn kokoro_lang(voice: &Voice) -> (&'static str, &'static str) {
    match (voice.language.as_str(), voice.region.as_deref()) {
        ("en", Some("GB")) => ("en-gb", "lexicon-gb-en.txt"),
        ("en", _) => ("en-us", "lexicon-us-en.txt"),
        ("zh", _) => ("zh", "lexicon-zh.txt"),
        ("es", _) => ("es", "lexicon-us-en.txt"),
        ("fr", _) => ("fr", "lexicon-us-en.txt"),
        ("hi", _) => ("hi", "lexicon-us-en.txt"),
        ("it", _) => ("it", "lexicon-us-en.txt"),
        ("ja", _) => ("ja", "lexicon-us-en.txt"),
        ("pt", _) => ("pt-br", "lexicon-us-en.txt"),
        _ => ("en-us", "lexicon-us-en.txt"),
    }
}

fn model_config(pack: &InstalledPack, voice: &Voice) -> OfflineTtsConfig {
    let dir = pack_dir(&pack.pack.id);
    let path = |name: &str| Some(dir.join(name).to_string_lossy().into_owned());
    let existing = |name: &str| dir.join(name).exists().then(|| path(name)).flatten();

    let mut config = OfflineTtsConfig::default();
    match pack.pack.family {
        Family::Piper => {
            let vits = &mut config.model.vits;
            vits.model = path(&pack.model_file);
            vits.tokens = path("tokens.txt");
            vits.data_dir = existing("espeak-ng-data");
        }
        Family::Kokoro => {
            let (lang, lexicon) = kokoro_lang(voice);
            let kokoro = &mut config.model.kokoro;
            kokoro.model = path(&pack.model_file);
            kokoro.voices = path("voices.bin");
            kokoro.tokens = path("tokens.txt");
            kokoro.data_dir = existing("espeak-ng-data");
            kokoro.dict_dir = existing("dict");
            // Chinese text inside other languages still needs its lexicon.
            let mut lexicons = vec![lexicon];
            if lexicon != "lexicon-zh.txt" {
                lexicons.push("lexicon-zh.txt");
            }
            kokoro.lexicon = join_existing(&dir, &lexicons);
            if !lang.starts_with("en") && lang != "zh" {
                kokoro.lang = Some(lang.to_string());
            }
            if lang == "zh" {
                config.rule_fsts =
                    join_existing(&dir, &["phone-zh.fst", "date-zh.fst", "number-zh.fst"]);
            }
        }
    }
    config.model.num_threads = threads();
    config.max_num_sentences = 1;
    config
}

/// Comma-separated paths of the files in `names` that exist under `dir`.
fn join_existing(dir: &std::path::Path, names: &[&str]) -> Option<String> {
    let paths: Vec<String> = names
        .iter()
        .map(|name| dir.join(name))
        .filter(|path| path.exists())
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    (!paths.is_empty()).then(|| paths.join(","))
}

/// Leaves cores free for the UI and the next block's synthesis.
fn threads() -> i32 {
    std::thread::available_parallelism()
        .map_or(2, |n| n.get() / 2)
        .clamp(1, 4) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs network and ~70 MB: `cargo test -p book-core live_piper -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn live_piper_voice_installs_and_speaks() {
        let catalog = super::super::fetch_catalog().await.unwrap();
        let pack = catalog
            .iter()
            .find(|p| p.id == "vits-piper-fr_FR-siwis-medium")
            .expect("French Piper voice in catalog");
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let installed = super::super::install_pack(pack, &cancel, |_, _| {})
            .await
            .unwrap();
        assert_eq!(installed.voices.len(), 1);
        let voice = &installed.voices[0];
        assert_eq!(voice.label(), "French (FR) · Siwis");

        let engine = LocalEngine::new();
        let (samples, rate) = engine
            .synthesize(&voice.id, "Bonjour, je lis ce chapitre pour vous.", 1.0)
            .unwrap();
        assert_eq!(rate, 22050);
        assert!(samples.len() > rate as usize, "{} samples", samples.len());
        super::super::delete_pack(&pack.id).unwrap();
    }
}
