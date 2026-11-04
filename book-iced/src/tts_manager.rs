use anyhow::Result;
use book_core::ai::cloud::CloudConfig;
use kokoro_tiny::TtsEngine as KokoroEngine;
use rodio::{OutputStream, Sink, Source, buffer::SamplesBuffer};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tokio::sync::oneshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtsProvider {
    OnDevice,
    Cloud,
}

impl std::fmt::Display for TtsProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TtsProvider::OnDevice => write!(f, "💻 On-Device (Kokoro)"),
            TtsProvider::Cloud => write!(f, "☁️ Cloud (OpenAI-compatible)"),
        }
    }
}

/// Synthesized speech ready to be handed to the audio player.
#[derive(Debug, Clone)]
pub struct TtsAudio {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    /// Playback speed applied by the sink (cloud audio already has the rate baked in).
    pub playback_speed: f32,
}

pub enum AudioCommand {
    Play {
        audio: TtsAudio,
        /// Fired once the clip has played to the end. Dropped without firing if the
        /// clip is stopped or replaced.
        done: oneshot::Sender<()>,
    },
    Stop,
    Pause,
    Resume,
}

/// Handle to the audio thread. Cheap to clone and never blocks the caller.
#[derive(Clone)]
pub struct AudioPlayer {
    sender: Sender<AudioCommand>,
}

impl Default for AudioPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioPlayer {
    pub fn new() -> Self {
        let (sender, receiver) = channel::<AudioCommand>();

        thread::spawn(move || {
            let (_stream, stream_handle) = match OutputStream::try_default() {
                Ok((s, h)) => (Some(s), Some(h)),
                Err(e) => {
                    eprintln!("Failed to open audio output stream: {}", e);
                    (None, None)
                }
            };

            let mut current: Option<(Sink, oneshot::Sender<()>)> = None;
            // Survives clip changes so audio synthesized while paused doesn't start playing.
            let mut paused = false;

            loop {
                let cmd = match receiver.recv_timeout(Duration::from_millis(30)) {
                    Ok(cmd) => Some(cmd),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                };

                match cmd {
                    Some(AudioCommand::Play { audio, done }) => {
                        if let Some((sink, _)) = current.take() {
                            sink.stop();
                        }
                        match stream_handle.as_ref().map(Sink::try_new) {
                            Some(Ok(sink)) => {
                                sink.set_speed(audio.playback_speed);
                                if paused {
                                    sink.pause();
                                }
                                sink.append(SamplesBuffer::new(
                                    1,
                                    audio.sample_rate,
                                    audio.samples,
                                ));
                                current = Some((sink, done));
                            }
                            // No audio device: report the clip as finished so callers don't hang.
                            _ => {
                                let _ = done.send(());
                            }
                        }
                    }
                    Some(AudioCommand::Stop) => {
                        paused = false;
                        if let Some((sink, _)) = current.take() {
                            sink.stop();
                        }
                    }
                    Some(AudioCommand::Pause) => {
                        paused = true;
                        if let Some((ref sink, _)) = current {
                            sink.pause();
                        }
                    }
                    Some(AudioCommand::Resume) => {
                        paused = false;
                        if let Some((ref sink, _)) = current {
                            sink.play();
                        }
                    }
                    None => {}
                }

                if current.as_ref().is_some_and(|(sink, _)| sink.empty())
                    && let Some((_, done)) = current.take()
                {
                    let _ = done.send(());
                }
            }
        });

        Self { sender }
    }

    /// Starts playing `audio`, replacing anything currently playing. The returned
    /// receiver resolves `Ok(())` when the clip finishes, or `Err` if it was cut short.
    pub fn play(&self, audio: TtsAudio) -> oneshot::Receiver<()> {
        let (done, finished) = oneshot::channel();
        let _ = self.sender.send(AudioCommand::Play { audio, done });
        finished
    }

    pub fn stop(&self) {
        let _ = self.sender.send(AudioCommand::Stop);
    }

    pub fn pause(&self) {
        let _ = self.sender.send(AudioCommand::Pause);
    }

    pub fn resume(&self) {
        let _ = self.sender.send(AudioCommand::Resume);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TtsVoiceOption {
    pub id: String,
    pub name: String,
}

impl std::fmt::Display for TtsVoiceOption {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name)
    }
}

/// Voices of the OpenAI speech API; other OpenAI-compatible providers mostly mirror them.
pub fn cloud_voice_options() -> Vec<TtsVoiceOption> {
    [
        ("alloy", "Alloy (Neutral)"),
        ("ash", "Ash (Male)"),
        ("coral", "Coral (Female, warm)"),
        ("echo", "Echo (Male)"),
        ("fable", "Fable (British, storyteller)"),
        ("nova", "Nova (Female, bright)"),
        ("onyx", "Onyx (Male, deep)"),
        ("sage", "Sage (Female, calm)"),
        ("shimmer", "Shimmer (Female, soft)"),
    ]
    .into_iter()
    .map(|(id, name)| TtsVoiceOption {
        id: id.to_string(),
        name: name.to_string(),
    })
    .collect()
}

pub fn format_voice_display(id: &str) -> String {
    match id {
        "af_heart" => "❤️ Heart (US Female - Best)".to_string(),
        "af_bella" => "Bella (US Female)".to_string(),
        "af_sarah" => "Sarah (US Female)".to_string(),
        "af_nova" => "Nova (US Female)".to_string(),
        "af_sky" => "Sky (US Female)".to_string(),
        "af_nicole" => "Nicole (US Female)".to_string(),
        "af_alloy" => "Alloy (US Female)".to_string(),
        "af_jessica" => "Jessica (US Female)".to_string(),
        "af_kore" => "Kore (US Female)".to_string(),
        "af_river" => "River (US Female)".to_string(),
        "af_aoede" => "Aoede (US Female)".to_string(),
        "am_michael" => "⭐ Michael (US Male - Best)".to_string(),
        "am_adam" => "Adam (US Male)".to_string(),
        "am_eric" => "Eric (US Male)".to_string(),
        "am_fenrir" => "Fenrir (US Male)".to_string(),
        "am_liam" => "Liam (US Male)".to_string(),
        "am_onyx" => "Onyx (US Male)".to_string(),
        "am_puck" => "Puck (US Male)".to_string(),
        "am_echo" => "Echo (US Male)".to_string(),
        "am_santa" => "Santa (US Male)".to_string(),
        "bf_emma" => "Emma (UK Female)".to_string(),
        "bf_isabella" => "Isabella (UK Female)".to_string(),
        "bf_alice" => "Alice (UK Female)".to_string(),
        "bf_lily" => "Lily (UK Female)".to_string(),
        "bm_george" => "George (UK Male)".to_string(),
        "bm_daniel" => "Daniel (UK Male)".to_string(),
        "bm_fable" => "Fable (UK Male)".to_string(),
        "bm_lewis" => "Lewis (UK Male)".to_string(),
        "jf_gongitsune" => "Gongitsune (JP Female)".to_string(),
        "jf_alpha" => "Alpha (JP Female)".to_string(),
        "jf_nezumi" => "Nezumi (JP Female)".to_string(),
        "jf_tebukuro" => "Tebukuro (JP Female)".to_string(),
        "jm_kumo" => "Kumo (JP Male)".to_string(),
        "zf_xiaoxiao" => "Xiaoxiao (CN Female)".to_string(),
        "zf_xiaoni" => "Xiaoni (CN Female)".to_string(),
        "zf_xiaobei" => "Xiaobei (CN Female)".to_string(),
        "zf_xiaoyi" => "Xiaoyi (CN Female)".to_string(),
        "zm_yunyang" => "Yunyang (CN Male)".to_string(),
        "zm_yunxia" => "Yunxia (CN Male)".to_string(),
        "zm_yunxi" => "Yunxi (CN Male)".to_string(),
        "zm_yunjian" => "Yunjian (CN Male)".to_string(),
        _ => {
            let parts: Vec<&str> = id.split('_').collect();
            if parts.len() == 2 {
                let prefix = match parts[0] {
                    "af" => "US Female",
                    "am" => "US Male",
                    "bf" => "UK Female",
                    "bm" => "UK Male",
                    "ef" => "ES Female",
                    "em" => "ES Male",
                    "ff" => "FR Female",
                    "hf" => "HI Female",
                    "hm" => "HI Male",
                    "if" => "IT Female",
                    "im" => "IT Male",
                    "jf" => "JP Female",
                    "jm" => "JP Male",
                    "pf" => "PT Female",
                    "pm" => "PT Male",
                    "zf" => "CN Female",
                    "zm" => "CN Male",
                    _ => parts[0],
                };
                let mut name = parts[1].to_string();
                if let Some(first) = name.get_mut(0..1) {
                    first.make_ascii_uppercase();
                }
                format!("{} ({})", name, prefix)
            } else {
                id.to_string()
            }
        }
    }
}

/// Owns the on-device engine and the audio player. Cloning is cheap; only
/// on-device synthesis takes the engine lock, so playback controls never block.
#[derive(Clone)]
pub struct TtsManager {
    engine: Arc<Mutex<KokoroEngine>>,
    player: AudioPlayer,
}

impl TtsManager {
    pub async fn new() -> Result<Self> {
        let engine = KokoroEngine::new().await.map_err(anyhow::Error::msg)?;
        let player = AudioPlayer::new();

        Ok(Self {
            engine: Arc::new(Mutex::new(engine)),
            player,
        })
    }

    pub fn voices_for_provider(&self, provider: TtsProvider) -> Vec<TtsVoiceOption> {
        match provider {
            TtsProvider::OnDevice => self.on_device_voice_options(),
            TtsProvider::Cloud => cloud_voice_options(),
        }
    }

    pub fn on_device_voice_options(&self) -> Vec<TtsVoiceOption> {
        let mut raw_voices = match self.engine.lock() {
            Ok(engine) => engine.voices(),
            Err(_) => Vec::new(),
        };
        raw_voices.sort();

        let top_priority = [
            "af_heart",
            "am_michael",
            "af_bella",
            "af_sarah",
            "af_nova",
            "af_sky",
            "af_nicole",
            "am_adam",
            "am_eric",
            "am_fenrir",
            "bf_emma",
            "bf_isabella",
            "bm_george",
            "bm_daniel",
        ];

        let mut result = Vec::new();

        for id in top_priority {
            if raw_voices.iter().any(|v| v == id) {
                result.push(TtsVoiceOption {
                    id: id.to_string(),
                    name: format_voice_display(id),
                });
            }
        }

        for id in &raw_voices {
            if !top_priority.contains(&id.as_str()) {
                result.push(TtsVoiceOption {
                    id: id.clone(),
                    name: format_voice_display(id),
                });
            }
        }

        result
    }

    /// Synthesizes using local Kokoro neural model with novel text preprocessing,
    /// sentence chunking, inter-sentence breath pauses, and acoustic boundary padding.
    /// Blocking: run it on a blocking thread.
    pub fn synthesize_on_device(&self, text: &str, voice: Option<&str>) -> Result<Vec<f32>> {
        let mut engine = self
            .engine
            .lock()
            .map_err(|_| anyhow::anyhow!("TTS engine lock poisoned"))?;
        let cleaned = crate::novel_preprocessor::preprocess_novel_text(text);
        let sentences = crate::novel_preprocessor::split_into_sentences(&cleaned);

        let mut all_samples = Vec::new();
        for (i, sentence) in sentences.iter().enumerate() {
            let s = sentence.trim();
            if s.is_empty() {
                continue;
            }
            let samples = engine.synthesize(s, voice).map_err(anyhow::Error::msg)?;
            all_samples.extend(samples);

            if i + 1 < sentences.len() {
                all_samples.extend(crate::novel_preprocessor::inter_sentence_silence(
                    24000, 0.120,
                ));
            }
        }

        if all_samples.is_empty() {
            all_samples = vec![0.0; 2400];
        }

        let padded = crate::novel_preprocessor::add_acoustic_boundary_padding(all_samples, 24000);
        Ok(padded)
    }

    /// Synthesizes with an OpenAI-compatible `/audio/speech` endpoint, decoding the MP3
    /// reply and adding acoustic boundary padding. The speed is applied by the provider.
    pub async fn synthesize_cloud(
        config: &CloudConfig,
        text: &str,
        voice: &str,
        speed: f32,
    ) -> Result<(Vec<f32>, u32)> {
        let cleaned = crate::novel_preprocessor::preprocess_novel_text(text);
        let mp3_bytes = book_core::ai::cloud::speech(config, &cleaned, voice, speed).await?;

        let cursor = std::io::Cursor::new(mp3_bytes);
        let decoder = rodio::Decoder::new(cursor)
            .map_err(|e| anyhow::anyhow!("Failed to decode MP3 stream: {:?}", e))?;

        let sample_rate = decoder.sample_rate();
        let channels = decoder.channels();
        let raw_samples: Vec<f32> = decoder.convert_samples::<f32>().collect();

        let mono_samples = if channels == 2 {
            raw_samples.chunks(2).map(|c| (c[0] + c[1]) * 0.5).collect()
        } else {
            raw_samples
        };

        let padded =
            crate::novel_preprocessor::add_acoustic_boundary_padding(mono_samples, sample_rate);
        Ok((padded, sample_rate))
    }

    /// Synthesizes `text` with the given provider, off the UI thread.
    /// `cloud` is the speech endpoint, required for `TtsProvider::Cloud`.
    pub async fn synthesize(
        &self,
        provider: TtsProvider,
        text: String,
        voice: String,
        speed: f32,
        cloud: Option<&CloudConfig>,
    ) -> Result<TtsAudio> {
        match provider {
            TtsProvider::Cloud => {
                let config = cloud.ok_or_else(|| {
                    anyhow::anyhow!(
                        "Set up a cloud provider in Settings → Reading assistant → Cloud first"
                    )
                })?;
                let (samples, sample_rate) =
                    Self::synthesize_cloud(config, &text, &voice, speed).await?;
                Ok(TtsAudio {
                    samples,
                    sample_rate,
                    playback_speed: 1.0,
                })
            }
            TtsProvider::OnDevice => {
                let manager = self.clone();
                let samples = tokio::task::spawn_blocking(move || {
                    manager.synthesize_on_device(&text, Some(&voice))
                })
                .await??;
                Ok(TtsAudio {
                    samples,
                    sample_rate: 24000,
                    playback_speed: speed,
                })
            }
        }
    }

    pub fn play(&self, audio: TtsAudio) -> oneshot::Receiver<()> {
        self.player.play(audio)
    }

    pub fn stop(&self) {
        self.player.stop();
    }

    pub fn pause(&self) {
        self.player.pause();
    }

    pub fn resume(&self) {
        self.player.resume();
    }
}
