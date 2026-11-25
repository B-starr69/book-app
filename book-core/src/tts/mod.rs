//! Offline voices: a catalog of downloadable voice packs, installing and
//! removing them, and picking a language for a chapter.
//!
//! Packs come from sherpa-onnx's `tts-models` release: Piper voices (one
//! language each, ~45 languages in all) and Kokoro (several languages, many
//! speakers). Each installed pack lives in its own folder under
//! `<app data>/tts/<pack id>/` with a `pack.json` describing its voices.

#[cfg(feature = "local-tts")]
mod engine;
#[cfg(feature = "local-tts")]
pub use engine::LocalEngine;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::platform;

const RELEASE_API: &str =
    "https://api.github.com/repos/k2-fsa/sherpa-onnx/releases/tags/tts-models";
const CATALOG_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);
const PACK_FILE: &str = "pack.json";
/// Multi-speaker Piper packs can hold hundreds of speakers; offer the first few.
const MAX_SPEAKERS: usize = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    Piper,
    Kokoro,
}

/// A voice pack that can be downloaded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoicePack {
    /// Archive name without `.tar.bz2`; also the folder it installs to.
    pub id: String,
    pub family: Family,
    pub title: String,
    /// ISO 639-1 codes of the languages its voices speak.
    pub languages: Vec<String>,
    pub size_bytes: u64,
    pub url: String,
}

impl VoicePack {
    /// "Siwis · medium · 64 MB"
    pub fn summary(&self) -> String {
        format!("{} · {}", self.title, format_size(self.size_bytes))
    }
}

/// One speaker in an installed pack.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Voice {
    /// `<pack id>#<speaker>`, what settings store.
    pub id: String,
    pub speaker: i32,
    pub name: String,
    /// ISO 639-1.
    pub language: String,
    /// Accent or country, e.g. "US", "GB", "BR".
    pub region: Option<String>,
}

impl Voice {
    /// "French (FR) · Siwis"
    pub fn label(&self) -> String {
        let lang = language_name(&self.language);
        match &self.region {
            Some(region) => format!("{lang} ({region}) · {}", self.name),
            None => format!("{lang} · {}", self.name),
        }
    }
}

/// What `pack.json` holds for an installed pack.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstalledPack {
    #[serde(flatten)]
    pub pack: VoicePack,
    /// Model file, relative to the pack folder.
    pub model_file: String,
    pub voices: Vec<Voice>,
}

pub fn voices_dir() -> PathBuf {
    platform::get_app_data_dir().join("tts")
}

pub fn pack_dir(pack_id: &str) -> PathBuf {
    voices_dir().join(pack_id)
}

/// Splits a voice id into its pack and speaker.
pub fn parse_voice_id(id: &str) -> Option<(&str, i32)> {
    let (pack, speaker) = id.rsplit_once('#')?;
    Some((pack, speaker.parse().ok()?))
}

/// Installed packs, sorted by title. Unreadable folders are skipped.
pub fn installed_packs() -> Vec<InstalledPack> {
    installed_packs_in(&voices_dir())
}

fn installed_packs_in(dir: &Path) -> Vec<InstalledPack> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut packs: Vec<InstalledPack> = entries
        .flatten()
        .filter_map(|e| read_installed(&e.path()))
        .collect();
    packs.sort_by(|a, b| a.pack.title.cmp(&b.pack.title));
    packs
}

fn read_installed(dir: &Path) -> Option<InstalledPack> {
    let json = std::fs::read_to_string(dir.join(PACK_FILE)).ok()?;
    serde_json::from_str(&json).ok()
}

pub fn installed_pack(pack_id: &str) -> Option<InstalledPack> {
    read_installed(&pack_dir(pack_id))
}

/// Every installed voice, sorted by language then name.
pub fn installed_voices() -> Vec<Voice> {
    let mut voices: Vec<Voice> = installed_packs()
        .into_iter()
        .flat_map(|p| p.voices)
        .collect();
    voices.sort_by_key(|v| v.label());
    voices
}

pub fn delete_pack(pack_id: &str) -> Result<()> {
    if pack_id.is_empty() || pack_id.contains(['/', '\\']) || pack_id.starts_with('.') {
        bail!("Invalid voice pack id");
    }
    let dir = pack_dir(pack_id);
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Catalog
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct Release {
    assets: Vec<Asset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Asset {
    name: String,
    size: u64,
    browser_download_url: String,
}

/// Downloadable packs, newest list from GitHub, cached for a week. Falls back
/// to the cached list when offline.
pub async fn fetch_catalog() -> Result<Vec<VoicePack>> {
    let cache = voices_dir().join("catalog.json");
    let fresh = std::fs::metadata(&cache)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .is_some_and(|age| age < CATALOG_MAX_AGE);
    let cached = || -> Option<Vec<Asset>> {
        serde_json::from_str(&std::fs::read_to_string(&cache).ok()?).ok()
    };

    let assets = match fresh.then(cached).flatten() {
        Some(assets) => assets,
        None => match download_asset_list().await {
            Ok(assets) => {
                let _ = std::fs::create_dir_all(voices_dir());
                let _ = std::fs::write(&cache, serde_json::to_string(&assets)?);
                assets
            }
            Err(e) => cached().ok_or(e)?,
        },
    };
    Ok(catalog_from_assets(&assets))
}

async fn download_asset_list() -> Result<Vec<Asset>> {
    let release: Release = reqwest::Client::new()
        .get(RELEASE_API)
        .header(reqwest::header::USER_AGENT, "book-app")
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await?
        .error_for_status()
        .context("Couldn't load the voice list")?
        .json()
        .await?;
    Ok(release
        .assets
        .into_iter()
        .filter(|a| a.name.ends_with(".tar.bz2"))
        .collect())
}

/// Kokoro releases offered, with the languages their speakers cover.
const KOKORO_PACKS: &[(&str, &str, &[&str])] = &[(
    "kokoro-multi-lang-v1_0",
    "Kokoro v1.0 · 54 voices",
    &["en", "es", "fr", "hi", "it", "ja", "pt", "zh"],
)];

fn catalog_from_assets(assets: &[Asset]) -> Vec<VoicePack> {
    let mut packs = Vec::new();
    for asset in assets {
        let Some(id) = asset.name.strip_suffix(".tar.bz2") else {
            continue;
        };
        let base = VoicePack {
            id: id.to_string(),
            family: Family::Piper,
            title: String::new(),
            languages: Vec::new(),
            size_bytes: asset.size,
            url: asset.browser_download_url.clone(),
        };
        if let Some(piper) = parse_piper_name(id) {
            packs.push(VoicePack {
                title: piper.title(),
                languages: vec![piper.language],
                ..base
            });
        } else if let Some((_, title, langs)) = KOKORO_PACKS.iter().find(|(k, ..)| *k == id) {
            packs.push(VoicePack {
                family: Family::Kokoro,
                title: title.to_string(),
                languages: langs.iter().map(|l| l.to_string()).collect(),
                ..base
            });
        }
    }
    packs.sort_by(|a, b| a.title.cmp(&b.title));
    packs
}

/// Languages offered by `packs`, as (code, name) sorted by name.
pub fn catalog_languages(packs: &[VoicePack]) -> Vec<(String, String)> {
    let codes: BTreeMap<String, String> = packs
        .iter()
        .flat_map(|p| p.languages.iter())
        .map(|code| (language_name(code).to_string(), code.clone()))
        .collect();
    codes.into_iter().map(|(name, code)| (code, name)).collect()
}

#[derive(Debug, PartialEq)]
struct PiperName {
    language: String,
    region: String,
    voice: String,
    quality: Option<String>,
}

impl PiperName {
    fn title(&self) -> String {
        let name = pretty_name(&self.voice);
        match &self.quality {
            Some(q) => format!("{name} ({}) · {}", self.region, q.replace('_', "-")),
            None => format!("{name} ({})", self.region),
        }
    }
}

/// `vits-piper-fr_FR-siwis-medium` → fr / FR / siwis / medium. Quantized
/// variants (`-int8`, `-fp16`) are skipped: on desktop CPUs they're slower.
fn parse_piper_name(id: &str) -> Option<PiperName> {
    let rest = id.strip_prefix("vits-piper-")?;
    if rest.ends_with("-int8") || rest.ends_with("-fp16") {
        return None;
    }
    let (locale, voice) = rest.split_once('-')?;
    let (language, region) = locale.split_once('_')?;
    if !(2..=3).contains(&language.len()) || !language.chars().all(|c| c.is_ascii_lowercase()) {
        return None;
    }
    let (voice, quality) = match voice.rsplit_once('-') {
        Some((v, q)) if ["x_low", "low", "medium", "high"].contains(&q) => {
            (v.to_string(), Some(q.to_string()))
        }
        _ => (voice.to_string(), None),
    };
    Some(PiperName {
        language: language.to_string(),
        region: region.to_string(),
        voice,
        quality,
    })
}

/// "libritts_r" → "Libritts R".
fn pretty_name(raw: &str) -> String {
    raw.split(['_', '-'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            }
        })
        .collect::<Vec<String>>()
        .join(" ")
}

pub fn format_size(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1e9)
    } else {
        format!("{} MB", (bytes as f64 / 1e6).round())
    }
}

// ---------------------------------------------------------------------------
// Installing
// ---------------------------------------------------------------------------

/// Downloads and unpacks `pack`. `on_progress(downloaded, total)` reports the
/// download; unpacking happens afterwards on a blocking thread.
pub async fn install_pack(
    pack: &VoicePack,
    cancel: &AtomicBool,
    on_progress: impl FnMut(u64, u64),
) -> Result<InstalledPack> {
    let root = voices_dir();
    let archive = root.join(format!("{}.tar.bz2", pack.id));
    crate::ai::download_file(&pack.url, pack.size_bytes, &archive, cancel, on_progress).await?;

    let pack = pack.clone();
    let installed = tokio::task::spawn_blocking(move || {
        let result = unpack(&archive, &root, &pack);
        let _ = std::fs::remove_file(&archive);
        result
    })
    .await??;
    Ok(installed)
}

/// Extracts into a scratch folder first, so a failed unpack never leaves a
/// half-installed pack behind.
fn unpack(archive: &Path, root: &Path, pack: &VoicePack) -> Result<InstalledPack> {
    let staging = root.join(format!(".unpack-{}", pack.id));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    let file = std::fs::File::open(archive)?;
    tar::Archive::new(bzip2::read::BzDecoder::new(file))
        .unpack(&staging)
        .context("Couldn't unpack the voice pack")?;

    // Archives hold a single top-level folder named after the pack.
    let inner = staging.join(&pack.id);
    let content = if inner.is_dir() {
        inner
    } else {
        staging.clone()
    };
    let installed = describe(&content, pack)?;
    std::fs::write(
        content.join(PACK_FILE),
        serde_json::to_string_pretty(&installed)?,
    )?;

    let dest = pack_dir(&pack.id);
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::rename(&content, &dest)?;
    let _ = std::fs::remove_dir_all(&staging);
    Ok(installed)
}

/// Works out the model file and the voices of an unpacked pack.
fn describe(dir: &Path, pack: &VoicePack) -> Result<InstalledPack> {
    let (model_file, voices) = match pack.family {
        Family::Piper => {
            let model = find_file(dir, |name| name.ends_with(".onnx"))
                .context("The voice pack has no .onnx model")?;
            let piper = parse_piper_name(&pack.id).context("Unrecognised Piper pack name")?;
            let json = std::fs::read_to_string(dir.join(format!("{model}.json"))).ok();
            let speakers = json.as_deref().map(piper_speakers).unwrap_or_default();
            let voice_name = pretty_name(&piper.voice);
            let voices = if speakers.len() > 1 {
                speakers
                    .into_iter()
                    .take(MAX_SPEAKERS)
                    .map(|(name, id)| (format!("{voice_name} {}", pretty_name(&name)), id))
                    .collect()
            } else {
                vec![(voice_name, 0)]
            };
            let voices = voices
                .into_iter()
                .map(|(name, speaker)| Voice {
                    id: format!("{}#{speaker}", pack.id),
                    speaker,
                    name,
                    language: piper.language.clone(),
                    region: Some(piper.region.clone()),
                })
                .collect();
            (model, voices)
        }
        Family::Kokoro => {
            let model = ["model.onnx", "model.int8.onnx"]
                .into_iter()
                .find(|m| dir.join(m).exists())
                .context("The voice pack has no model.onnx")?
                .to_string();
            let names = onnx_metadata(&dir.join(&model), "speaker_names")
                .context("The Kokoro model doesn't list its speakers")?;
            let voices = names
                .split(',')
                .enumerate()
                .filter_map(|(sid, name)| {
                    let (language, region) = kokoro_language(name)?;
                    let short = name.split_once('_').map_or(name, |(_, n)| n);
                    Some(Voice {
                        id: format!("{}#{sid}", pack.id),
                        speaker: sid as i32,
                        name: pretty_name(short),
                        language: language.to_string(),
                        region: region.map(str::to_string),
                    })
                })
                .collect();
            (model, voices)
        }
    };
    Ok(InstalledPack {
        pack: pack.clone(),
        model_file,
        voices,
    })
}

fn find_file(dir: &Path, matches: impl Fn(&str) -> bool) -> Option<String> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .find(|name| matches(name))
}

/// Speakers from a Piper `.onnx.json`, by id.
fn piper_speakers(json: &str) -> Vec<(String, i32)> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let mut speakers: Vec<(String, i32)> = value
        .get("speaker_id_map")
        .and_then(|m| m.as_object())
        .map(|map| {
            map.iter()
                .filter_map(|(name, id)| Some((name.clone(), id.as_i64()? as i32)))
                .collect()
        })
        .unwrap_or_default();
    speakers.sort_by_key(|(_, id)| *id);
    speakers
}

/// Kokoro speaker prefixes: first letter is the language, second the gender.
fn kokoro_language(name: &str) -> Option<(&'static str, Option<&'static str>)> {
    Some(match name.chars().next()? {
        'a' => ("en", Some("US")),
        'b' => ("en", Some("GB")),
        'e' => ("es", None),
        'f' => ("fr", None),
        'h' => ("hi", None),
        'i' => ("it", None),
        'j' => ("ja", None),
        'p' => ("pt", Some("BR")),
        'z' => ("zh", None),
        _ => return None,
    })
}

/// Reads one `metadata_props` entry from an ONNX file without a protobuf
/// parser: entries are `0x0a <len> key 0x12 <len> value`.
fn onnx_metadata(model: &Path, key: &str) -> Option<String> {
    let bytes = std::fs::read(model).ok()?;
    let needle = key.as_bytes();
    let mut from = 0;
    while let Some(pos) = find(&bytes[from..], needle).map(|p| p + from) {
        let mut i = pos + needle.len();
        from = i;
        if bytes.get(i) != Some(&0x12) {
            continue;
        }
        i += 1;
        let (len, used) = read_varint(&bytes[i..])?;
        i += used;
        let value = bytes.get(i..i + len as usize)?;
        return String::from_utf8(value.to_vec()).ok();
    }
    None
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn read_varint(bytes: &[u8]) -> Option<(u64, usize)> {
    let mut value = 0u64;
    for (i, byte) in bytes.iter().take(10).enumerate() {
        value |= u64::from(byte & 0x7f) << (7 * i);
        if byte & 0x80 == 0 {
            return Some((value, i + 1));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Languages
// ---------------------------------------------------------------------------

/// ISO 639-1 codes and English names of the languages the app knows.
pub const LANGUAGES: &[(&str, &str)] = &[
    ("af", "Afrikaans"),
    ("ar", "Arabic"),
    ("bg", "Bulgarian"),
    ("bn", "Bengali"),
    ("ca", "Catalan"),
    ("cs", "Czech"),
    ("cy", "Welsh"),
    ("da", "Danish"),
    ("de", "German"),
    ("el", "Greek"),
    ("en", "English"),
    ("es", "Spanish"),
    ("et", "Estonian"),
    ("eu", "Basque"),
    ("fa", "Persian"),
    ("fi", "Finnish"),
    ("fr", "French"),
    ("ga", "Irish"),
    ("gu", "Gujarati"),
    ("he", "Hebrew"),
    ("hi", "Hindi"),
    ("hr", "Croatian"),
    ("hu", "Hungarian"),
    ("id", "Indonesian"),
    ("is", "Icelandic"),
    ("it", "Italian"),
    ("ja", "Japanese"),
    ("ka", "Georgian"),
    ("kk", "Kazakh"),
    ("ko", "Korean"),
    ("ku", "Kurdish"),
    ("lb", "Luxembourgish"),
    ("lt", "Lithuanian"),
    ("lv", "Latvian"),
    ("ml", "Malayalam"),
    ("mt", "Maltese"),
    ("ne", "Nepali"),
    ("nl", "Dutch"),
    ("no", "Norwegian"),
    ("pl", "Polish"),
    ("pt", "Portuguese"),
    ("ro", "Romanian"),
    ("ru", "Russian"),
    ("sk", "Slovak"),
    ("sl", "Slovenian"),
    ("sq", "Albanian"),
    ("sr", "Serbian"),
    ("sv", "Swedish"),
    ("sw", "Swahili"),
    ("te", "Telugu"),
    ("th", "Thai"),
    ("tl", "Tagalog"),
    ("tr", "Turkish"),
    ("uk", "Ukrainian"),
    ("ur", "Urdu"),
    ("vi", "Vietnamese"),
    ("zh", "Chinese"),
];

/// English name of an ISO 639-1 code; the code itself when unknown.
pub fn language_name(code: &str) -> &str {
    LANGUAGES
        .iter()
        .find(|(c, _)| *c == code)
        .map_or(code, |(_, name)| name)
}

/// Guesses the language of `text` (ISO 639-1), or `None` when unsure.
pub fn detect_language(text: &str) -> Option<&'static str> {
    let info = whatlang::detect(text)?;
    if !info.is_reliable() {
        return None;
    }
    use whatlang::Lang::*;
    Some(match info.lang() {
        Afr => "af",
        Ara => "ar",
        Bul => "bg",
        Ben => "bn",
        Cat => "ca",
        Ces => "cs",
        Dan => "da",
        Deu => "de",
        Ell => "el",
        Eng => "en",
        Spa => "es",
        Est => "et",
        Pes => "fa",
        Fin => "fi",
        Fra => "fr",
        Guj => "gu",
        Heb => "he",
        Hin => "hi",
        Hrv => "hr",
        Hun => "hu",
        Ind => "id",
        Ita => "it",
        Jpn => "ja",
        Kat => "ka",
        Kor => "ko",
        Lit => "lt",
        Lav => "lv",
        Mal => "ml",
        Nep => "ne",
        Nld => "nl",
        Nob => "no",
        Pol => "pl",
        Por => "pt",
        Ron => "ro",
        Rus => "ru",
        Slk => "sk",
        Slv => "sl",
        Srp => "sr",
        Swe => "sv",
        Tel => "te",
        Tha => "th",
        Tgl => "tl",
        Tur => "tr",
        Ukr => "uk",
        Urd => "ur",
        Vie => "vi",
        Cmn => "zh",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_piper_archive_names() {
        assert_eq!(
            parse_piper_name("vits-piper-fr_FR-siwis-medium"),
            Some(PiperName {
                language: "fr".into(),
                region: "FR".into(),
                voice: "siwis".into(),
                quality: Some("medium".into()),
            })
        );
        let libritts = parse_piper_name("vits-piper-en_US-libritts_r-medium").unwrap();
        assert_eq!(libritts.voice, "libritts_r");
        assert_eq!(libritts.title(), "Libritts R (US) · medium");
        assert_eq!(parse_piper_name("vits-piper-en_US-amy-low-int8"), None);
        assert_eq!(parse_piper_name("vits-coqui-fr-css10"), None);
        assert_eq!(
            parse_piper_name("vits-piper-en_GB-x_low").unwrap().quality,
            None
        );
    }

    #[test]
    fn builds_catalog_from_release_assets() {
        let asset = |name: &str| Asset {
            name: format!("{name}.tar.bz2"),
            size: 64_000_000,
            browser_download_url: format!("https://example.com/{name}.tar.bz2"),
        };
        let packs = catalog_from_assets(&[
            asset("vits-piper-fr_FR-siwis-medium"),
            asset("vits-piper-de_DE-thorsten-high"),
            asset("kokoro-multi-lang-v1_0"),
            asset("kokoro-int8-multi-lang-v1_0"),
            asset("vits-mms-eng"),
        ]);
        let ids: Vec<&str> = packs.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "kokoro-multi-lang-v1_0",
                "vits-piper-fr_FR-siwis-medium",
                "vits-piper-de_DE-thorsten-high"
            ]
        );
        let languages = catalog_languages(&packs);
        assert!(languages.contains(&("fr".into(), "French".into())));
        assert!(languages.contains(&("ja".into(), "Japanese".into())));
        assert_eq!(languages.first().unwrap().1, "Chinese");
    }

    #[test]
    fn reads_onnx_metadata_and_speakers() {
        let dir = std::env::temp_dir().join(format!("tts-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let model = dir.join("model.onnx");
        let names = "af_heart,bm_george,ff_siwis,xx_unknown";
        let mut bytes = b"\x08\x07junk\x0a\x0dspeaker_names\x12".to_vec();
        bytes.push(names.len() as u8);
        bytes.extend_from_slice(names.as_bytes());
        std::fs::write(&model, bytes).unwrap();
        assert_eq!(
            onnx_metadata(&model, "speaker_names").as_deref(),
            Some(names)
        );

        let pack = VoicePack {
            id: "kokoro-multi-lang-v1_0".into(),
            family: Family::Kokoro,
            title: "Kokoro".into(),
            languages: vec![],
            size_bytes: 1,
            url: String::new(),
        };
        let installed = describe(&dir, &pack).unwrap();
        let labels: Vec<String> = installed.voices.iter().map(Voice::label).collect();
        assert_eq!(
            labels,
            [
                "English (US) · Heart",
                "English (GB) · George",
                "French · Siwis"
            ]
        );
        assert_eq!(installed.voices[2].id, "kokoro-multi-lang-v1_0#2");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn piper_multi_speaker_json() {
        let json = r#"{"speaker_id_map": {"p239": 1, "p236": 0, "p240": 2}}"#;
        assert_eq!(
            piper_speakers(json),
            [
                ("p236".to_string(), 0),
                ("p239".to_string(), 1),
                ("p240".to_string(), 2)
            ]
        );
        assert!(piper_speakers("{}").is_empty());
    }

    #[test]
    fn detects_chapter_language() {
        assert_eq!(
            detect_language("Il était une fois, dans un royaume lointain, une jeune fille qui rêvait de voir la mer."),
            Some("fr")
        );
        assert_eq!(
            detect_language("The old lighthouse keeper climbed the stairs, as he had every night for forty years."),
            Some("en")
        );
        assert_eq!(
            parse_voice_id("vits-piper-fr_FR-siwis-medium#0"),
            Some(("vits-piper-fr_FR-siwis-medium", 0))
        );
        assert_eq!(parse_voice_id("alloy"), None);
    }

    #[test]
    fn rejects_path_like_pack_ids() {
        assert!(delete_pack("../etc").is_err());
        assert!(delete_pack("").is_err());
    }
}
