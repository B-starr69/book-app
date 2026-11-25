//! Translates a few paragraphs with the on-device model through the real
//! translation prompt. Run with:
//! cargo run --release -p book-core --example translate_smoke [-- --gpu] [-- <to> ]

use std::sync::atomic::AtomicBool;
use std::time::Instant;

use book_core::ai::{self, local::LocalLlm};
use book_core::translate::{self, BatchSize};

const PARAGRAPHS: &[&str] = &[
    "林雷站在训练场边，他的父亲霍格在庄园的台阶上看着他。",
    "“再来一次。”霍格说。",
    "林雷举起木剑，一直挥到双臂发抖。那天夜里，他独自在阁楼里，在一块松动的地板下发现了一枚灰暗的戒指。",
    "当一滴血碰到戒指时，一位身穿白袍的老人出现了，自称德林柯沃特，是五千年前的大魔导师。",
];

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let use_gpu = std::env::args().any(|a| a == "--gpu");
    let to = std::env::args()
        .skip(1)
        .find(|a| !a.starts_with("--"))
        .unwrap_or_else(|| "en".to_string());
    let model = ai::model_info(ai::DEFAULT_MODEL_ID).unwrap();
    let path = ai::model_path(model);
    let llm = LocalLlm::load(&path, use_gpu)?;
    let cancel = AtomicBool::new(false);

    let paragraphs: Vec<(usize, String)> = PARAGRAPHS
        .iter()
        .enumerate()
        .map(|(i, p)| (i, p.to_string()))
        .collect();
    let glossary = translate::parse_glossary("林雷 = Linley\n德林柯沃特 = Doehring Cowart");
    for batch in translate::batches(&paragraphs, BatchSize::Local) {
        let prompt = translate::translation_prompt(&batch, Some("zh"), &to, &glossary);
        let started = Instant::now();
        let reply = llm.generate(
            &prompt.system,
            &prompt.user,
            prompt.max_tokens,
            &cancel,
            |_| {},
        )?;
        eprintln!(
            "--- {} paragraphs in {:?}\n{reply}",
            batch.len(),
            started.elapsed()
        );
        let parsed = translate::parse_translation(&reply, &batch);
        for (index, original) in &batch {
            let good = parsed
                .get(index)
                .filter(|t| translate::looks_translated(original, t, &to));
            match good {
                Some(text) => println!("{index}: {text}"),
                None => {
                    // Same fallback as the app: through English.
                    let single = [(*index, original.clone())];
                    let p = translate::translation_prompt(&single, Some("zh"), "en", &glossary);
                    let en = llm.generate(&p.system, &p.user, p.max_tokens, &cancel, |_| {})?;
                    let en = translate::parse_translation(&en, &single)
                        .remove(index)
                        .unwrap_or_default();
                    let single = [(*index, en)];
                    let p = translate::translation_prompt(&single, Some("en"), &to, &glossary);
                    let out = llm.generate(&p.system, &p.user, p.max_tokens, &cancel, |_| {})?;
                    let out = translate::parse_translation(&out, &single).remove(index);
                    let ok = out
                        .as_deref()
                        .is_some_and(|t| translate::looks_translated(original, t, &to));
                    println!("{index} (via English, ok={ok}): {out:?}");
                }
            }
        }
    }
    Ok(())
}
