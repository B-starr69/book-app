//! Chat prompts for models whose format llama.cpp's built-in templates don't know: the model's
//! own template, a Jinja program from its GGUF file, rendered here.

use anyhow::{Context, Result};
use minijinja::{context, Environment, Error, ErrorKind};

/// The prompt for one system and one user message, ready for the model's reply, from the
/// model's own chat `template`. `bos` and `eos` are the model's start and end tokens as text,
/// which templates write in themselves.
pub fn render(template: &str, system: &str, user: &str, bos: &str, eos: &str) -> Result<String> {
    let mut env = Environment::new();
    env.set_unknown_method_callback(minijinja_contrib::pycompat::unknown_method_callback);
    // Templates call these to refuse input they can't format, and some print today's date.
    env.add_function(
        "raise_exception",
        |message: String| -> Result<String, Error> {
            Err(Error::new(ErrorKind::InvalidOperation, message))
        },
    );
    env.add_function("strftime_now", |_format: String| String::new());
    env.add_template("chat", template)
        .context("The model's chat template can't be read")?;
    let messages = [
        context! { role => "system", content => system },
        context! { role => "user", content => user },
    ];
    env.get_template("chat")?
        .render(context! {
            messages => messages,
            add_generation_prompt => true,
            enable_thinking => false,
            bos_token => bos,
            eos_token => eos,
        })
        .context("The model's chat template failed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gemma_4s_own_template_gives_its_turn_format() {
        let template = include_str!("../../tests/fixtures/gemma-4-chat-template.jinja");
        let prompt = render(template, "Be brief.", "Hello.", "<bos>", "<turn|>").unwrap();
        assert_eq!(
            prompt,
            "<bos><|turn>system\nBe brief.<turn|>\n<|turn>user\nHello.<turn|>\n<|turn>model\n"
        );
    }

    #[test]
    fn a_chatml_template_renders_too() {
        let template = "{% for m in messages %}<|im_start|>{{ m.role }}\n{{ m.content.strip() }}\
                        <|im_end|>\n{% endfor %}{% if add_generation_prompt %}<|im_start|>assistant\n\
                        {% endif %}";
        let prompt = render(template, " Be brief. ", "Hello.", "", "").unwrap();
        assert_eq!(
            prompt,
            "<|im_start|>system\nBe brief.<|im_end|>\n<|im_start|>user\nHello.<|im_end|>\n\
             <|im_start|>assistant\n"
        );
    }

    #[test]
    fn a_template_that_refuses_says_so() {
        let template = "{{ raise_exception('System role not supported') }}";
        assert!(render(template, "s", "u", "", "").is_err());
    }
}
