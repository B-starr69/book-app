use regex::Regex;
use std::sync::LazyLock;

static RE_EM_DASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"——|---|--|—").unwrap());
static RE_STUTTER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b([a-zA-Z])-([a-zA-Z]+)").unwrap());
static RE_AH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\ba+h+\b").unwrap());
static RE_UGH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bu+g+h+\b").unwrap());
static RE_TSK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bt+s+k+\b").unwrap());
static RE_TCH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bt+c+h+\b").unwrap());
static RE_NO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bn+o{3,}\b").unwrap());
static RE_HAHA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bh+a{3,}h*\b").unwrap());
static RE_ACTION_ASTERISKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\*([^*]+)\*").unwrap());
static RE_MULTI_EXCLAM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"!{2,}").unwrap());
static RE_MULTI_QUESTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\?{2,}").unwrap());
static RE_EXCLAM_QUESTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"!+\?+|\?+!+").unwrap());
static RE_MULTI_SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[ \t]+").unwrap());

/// Collapses 3 or more repeated identical characters down to at most 2.
/// (e.g. "sooooo" -> "soo", "whaaat" -> "what")
fn collapse_repeated_letters(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut prev_char = None;
    let mut repeat_count = 0;

    for c in text.chars() {
        if c.is_alphabetic() && Some(c) == prev_char {
            repeat_count += 1;
            if repeat_count <= 2 {
                result.push(c);
            }
        } else {
            prev_char = Some(c);
            repeat_count = 1;
            result.push(c);
        }
    }
    result
}

/// Cleans and formats raw novel text specifically for natural TTS voice narration.
/// Cures:
/// - "dash dash" or weird robotic pauses on novel em-dashes
/// - "ahhhhhh", "nooooo", "ughhh", "tsk" reading artifacts
/// - Stuttering hyphens (e.g. "w-what?" -> "w... what?")
/// - Novel quotes and missing end punctuation (preventing abrupt cutoff)
pub fn preprocess_novel_text(raw: &str) -> String {
    let mut text = raw.trim().to_string();
    if text.is_empty() {
        return text;
    }

    // 1. Normalize typographic quotes and novel brackets
    text = text
        .replace(['“', '”', '「', '」', '『', '』', '【', '】'], "\"")
        .replace(['‘', '’'], "'")
        .replace('…', "...");

    // 2. Character stuttering: "w-what" -> "w... what", "I-I" -> "I... I"
    text = RE_STUTTER.replace_all(&text, "$1... $2").to_string();

    // 3. Sound effect normalization
    // "tsk" / "tch" -> "tisk"
    text = RE_TSK.replace_all(&text, "tisk").to_string();
    text = RE_TCH.replace_all(&text, "tisk").to_string();

    // "ahhhhh" -> "ah..."
    text = RE_AH.replace_all(&text, "ah...").to_string();

    // "ughhhh" -> "ugh"
    text = RE_UGH.replace_all(&text, "ugh").to_string();

    // "nooooo" -> "nooo!"
    text = RE_NO.replace_all(&text, "no!").to_string();

    // "haaaaah" -> "haha!"
    text = RE_HAHA.replace_all(&text, "haha!").to_string();

    // 4. Collapse any other 3+ repeated identical letters to 2
    // e.g. "sooooo" -> "soo", "whaaat" -> "what"
    text = collapse_repeated_letters(&text);

    // 5. Replace em-dashes with comma pauses or ellipsis pauses
    // "--" or "—" in dialogue represents an interruption or pause
    text = RE_EM_DASH.replace_all(&text, ", ").to_string();

    // 6. Action asterisks: *sigh* -> sigh
    text = RE_ACTION_ASTERISKS.replace_all(&text, "$1").to_string();

    // 7. Normalize repeated punctuation
    text = RE_EXCLAM_QUESTION.replace_all(&text, "?!").to_string();
    text = RE_MULTI_EXCLAM.replace_all(&text, "!").to_string();
    text = RE_MULTI_QUESTION.replace_all(&text, "?").to_string();

    // 8. Clean up multiple spaces
    text = RE_MULTI_SPACE.replace_all(&text, " ").to_string();
    text = text.trim().to_string();

    // 9. Ensure the text ends with terminal punctuation to prevent vocoder truncation
    if !text.is_empty() {
        let last_char = text.chars().last().unwrap();
        if !matches!(last_char, '.' | '!' | '?' | '"' | '\'') {
            text.push('.');
        }
    }

    text
}

/// Splits long paragraphs into individual sentences to prevent neural TTS buffer overflow
/// and allow natural pacing between thoughts.
pub fn split_into_sentences(text: &str) -> Vec<String> {
    let text = text.trim();
    if text.len() <= 60 {
        return vec![text.to_string()];
    }

    let mut sentences = Vec::new();
    let mut current = String::new();
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();

    let mut in_quotes = false;
    let mut i = 0;

    while i < len {
        let c = chars[i];
        current.push(c);

        if c == '"' {
            in_quotes = !in_quotes;
        }

        // Check for sentence terminator: '.', '!', '?'
        if (c == '.' || c == '!' || c == '?') && !in_quotes {
            // Check if followed by quote or space or end
            let mut next_idx = i + 1;
            while next_idx < len && (chars[next_idx] == '"' || chars[next_idx] == '\'') {
                current.push(chars[next_idx]);
                next_idx += 1;
            }

            if next_idx >= len || chars[next_idx].is_whitespace() {
                let trimmed = current.trim().to_string();
                if !trimmed.is_empty() {
                    sentences.push(trimmed);
                }
                current.clear();
                i = next_idx;
                // skip whitespace
                while i < len && chars[i].is_whitespace() {
                    i += 1;
                }
                continue;
            }
        }

        i += 1;
    }

    let remaining = current.trim().to_string();
    if !remaining.is_empty() {
        sentences.push(remaining);
    }

    if sentences.is_empty() {
        vec![text.to_string()]
    } else {
        sentences
    }
}

/// Adds silence padding (in samples at 24000 Hz) to the beginning and end of audio.
/// - Pre-padding (60ms = 1440 samples): prevents hardware/vocoder from cutting first consonant.
/// - Post-padding (120ms = 2880 samples): allows trailing vowel to naturally decay without abrupt cutoff.
pub fn add_acoustic_boundary_padding(samples: Vec<f32>, sample_rate: u32) -> Vec<f32> {
    let pre_samples = ((sample_rate as f32) * 0.060) as usize; // 60ms
    let post_samples = ((sample_rate as f32) * 0.120) as usize; // 120ms

    let mut padded = Vec::with_capacity(pre_samples + samples.len() + post_samples);
    padded.resize(pre_samples, 0.0);
    padded.extend(samples);
    padded.resize(padded.len() + post_samples, 0.0);
    padded
}

/// Creates a short silence gap (in samples) for inter-sentence breathing.
pub fn inter_sentence_silence(sample_rate: u32, duration_secs: f32) -> Vec<f32> {
    let count = ((sample_rate as f32) * duration_secs) as usize;
    vec![0.0; count]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_novel_text_preprocessing() {
        let input = "\"W-what are you doing?!\" Linley yelled--he couldn't believe it. Ahhhhh! Tsk, *sigh* nooooo way!";
        let cleaned = preprocess_novel_text(input);
        assert!(cleaned.contains("W... what"));
        assert!(cleaned.contains("yelled, he"));
        assert!(cleaned.contains("ah..."));
        assert!(cleaned.contains("tisk"));
        assert!(cleaned.contains("sigh"));
        assert!(cleaned.contains("no! way!"));
    }

    #[test]
    fn test_sentence_splitting() {
        let text = "First sentence was long and dramatic! Second sentence followed right after. \"And here is dialogue,\" he said.";
        let sentences = split_into_sentences(text);
        assert_eq!(sentences.len(), 3);
        assert_eq!(sentences[0], "First sentence was long and dramatic!");
        assert_eq!(sentences[1], "Second sentence followed right after.");
        assert_eq!(sentences[2], "\"And here is dialogue,\" he said.");
    }
}
