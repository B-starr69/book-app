use anyhow::Result;
use book_core::ai::cloud::CloudConfig;
use rodio::{OutputStream, Sink, Source, buffer::SamplesBuffer};
#[cfg(feature = "local-tts")]
use std::sync::Arc;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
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
            TtsProvider::OnDevice => write!(f, "Offline voices"),
            TtsProvider::Cloud => write!(f, "Cloud (OpenAI-compatible)"),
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
    /// ISO 639-1 language of an offline voice; cloud voices speak anything.
    pub language: Option<String>,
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
        language: None,
    })
    .collect()
}

/// Installed offline voices, sorted by language.
pub fn offline_voice_options() -> Vec<TtsVoiceOption> {
    book_core::tts::installed_voices()
        .into_iter()
        .map(|v| TtsVoiceOption {
            name: v.label(),
            id: v.id,
            language: Some(v.language),
        })
        .collect()
}

pub fn voices_for_provider(provider: TtsProvider) -> Vec<TtsVoiceOption> {
    match provider {
        TtsProvider::OnDevice => offline_voice_options(),
        TtsProvider::Cloud => cloud_voice_options(),
    }
}

/// A short line to try a voice with, in its own language.
pub fn sample_sentence(language: Option<&str>) -> &'static str {
    match language {
        Some("fr") => "Il prit une profonde inspiration : son voyage ne faisait que commencer.",
        Some("es") => "Respiró hondo: su viaje apenas comenzaba.",
        Some("de") => "Er holte tief Luft – seine Reise hatte gerade erst begonnen.",
        Some("it") => "Fece un respiro profondo: il suo viaggio era appena cominciato.",
        Some("pt") => "Ele respirou fundo: sua jornada estava apenas começando.",
        Some("nl") => "Hij haalde diep adem: zijn reis was nog maar net begonnen.",
        Some("ru") => "Он глубоко вздохнул: его путешествие только начиналось.",
        Some("uk") => "Він глибоко вдихнув: його подорож тільки починалася.",
        Some("pl") => "Wziął głęboki oddech: jego podróż dopiero się zaczynała.",
        Some("tr") => "Derin bir nefes aldı: yolculuğu daha yeni başlıyordu.",
        Some("ar") => "أخذ نفسًا عميقًا، فرحلته بدأت للتو.",
        Some("zh") => "他深吸了一口气，他的旅程才刚刚开始。",
        Some("ja") => "彼は深く息を吸った。旅はまだ始まったばかりだった。",
        Some("hi") => "उसने गहरी साँस ली, उसकी यात्रा अभी शुरू ही हुई थी।",
        Some("vi") => "Anh hít một hơi thật sâu: cuộc hành trình của anh chỉ vừa mới bắt đầu.",
        _ => "Linley took a deep breath. His journey had just begun, and no way was he giving up!",
    }
}

/// Owns the offline engine and the audio player. Cloning is cheap; only
/// offline synthesis takes the engine lock, so playback controls never block.
#[derive(Clone)]
pub struct TtsManager {
    #[cfg(feature = "local-tts")]
    engine: Arc<book_core::tts::LocalEngine>,
    player: AudioPlayer,
}

impl Default for TtsManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TtsManager {
    /// Models load on first use, so this is instant.
    pub fn new() -> Self {
        Self {
            #[cfg(feature = "local-tts")]
            engine: Arc::new(book_core::tts::LocalEngine::new()),
            player: AudioPlayer::new(),
        }
    }

    /// Synthesizes with an installed voice pack. Blocking: run it on a blocking thread.
    #[cfg(feature = "local-tts")]
    fn synthesize_offline(&self, text: &str, voice: &str, speed: f32) -> Result<TtsAudio> {
        let cleaned = crate::novel_preprocessor::preprocess_novel_text(text);
        let (samples, sample_rate) = self.engine.synthesize(voice, &cleaned, speed)?;
        Ok(TtsAudio {
            samples: crate::novel_preprocessor::add_acoustic_boundary_padding(samples, sample_rate),
            sample_rate,
            playback_speed: 1.0,
        })
    }

    #[cfg(not(feature = "local-tts"))]
    fn synthesize_offline(&self, _text: &str, _voice: &str, _speed: f32) -> Result<TtsAudio> {
        anyhow::bail!("This build has no offline voices; use a cloud voice")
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
                tokio::task::spawn_blocking(move || {
                    manager.synthesize_offline(&text, &voice, speed)
                })
                .await?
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
