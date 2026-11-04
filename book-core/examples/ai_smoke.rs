//! Downloads the default model if needed and summarises a short passage.
//! Run with: cargo run --release -p book-core --example ai_smoke [-- [--gpu] [chapter.txt]]

use std::sync::atomic::AtomicBool;
use std::time::Instant;

use book_core::ai::{self, local::LocalLlm, prompts};

const PASSAGE: &str = "Linley stood at the edge of the training ground while his father, Hogg, \
watched from the steps of the manor. 'Again,' Hogg said. Linley raised the wooden sword and \
swung until his arms shook. Later that night, alone in the attic, he found a dull grey ring \
beneath a loose floorboard. When a drop of his blood touched it, an old man in white robes \
appeared and named himself Doehring Cowart, a Grand Magus from five thousand years ago.";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let use_gpu = std::env::args().any(|a| a == "--gpu");
    let passage = match std::env::args().skip(1).find(|a| !a.starts_with("--")) {
        Some(path) => std::fs::read_to_string(path)?,
        None => PASSAGE.to_string(),
    };
    let model = ai::model_info(ai::DEFAULT_MODEL_ID).unwrap();
    let cancel = AtomicBool::new(false);
    let mut last_pct = u64::MAX;
    let path = ai::download_model(model, &cancel, |done, total| {
        let pct = done * 100 / total.max(1);
        if pct != last_pct && pct % 5 == 0 {
            eprintln!("download {pct}%");
            last_pct = pct;
        }
    })
    .await?;

    let started = Instant::now();
    let llm = LocalLlm::load(&path, use_gpu)?;
    eprintln!("loaded in {:?} ({})", started.elapsed(), llm.acceleration());

    let prompt = prompts::chapter_notes("Chapter 1", &passage);
    let started = Instant::now();
    let mut first_piece = None;
    let mut pieces = 0u32;
    let reply = llm.generate(
        &prompt.system,
        &prompt.user,
        prompt.max_tokens,
        &cancel,
        |piece| {
            first_piece.get_or_insert_with(|| started.elapsed());
            pieces += 1;
            eprint!("{piece}")
        },
    )?;
    let total = started.elapsed();
    let reading = first_piece.unwrap_or(total);
    let writing = (total - reading).as_secs_f32().max(0.001);
    eprintln!(
        "\n--- generated in {total:?}: reading {reading:?}, writing {pieces} pieces at {:.1}/s",
        pieces as f32 / writing
    );
    println!("{:#?}", prompts::parse_chapter_notes(&reply));
    Ok(())
}
