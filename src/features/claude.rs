//! /claude: ask Claude a question.
//!
//! Each question is one run of Claude Code (`claude -p`), signed in to the owner's own Claude
//! plan with CLAUDE_CODE_OAUTH_TOKEN. That is only allowed for the plan's owner, so only
//! their own Discord accounts can ask. To let anyone else ask, switch to a Claude API key first.

use std::process::Stdio;
use std::time::Duration;

use poise::serenity_prelude as serenity;
use serde::Deserialize;
use serenity::{CreateAttachment, CreateEmbed};
use tokio::io::AsyncWriteExt;
use tokio::process::Command as Process;

use crate::bot::{Command, Context, Data, Error};
use crate::util::{escape, truncate};

/// Must stay well under the 15 minutes that Discord gives a command to answer.
const TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Discord's limits on an embed.
const MAX_TITLE: usize = 256;
const MAX_DESCRIPTION: usize = 4096;

const SYSTEM_PROMPT: &str = "\
You answer questions sent through a Discord bot. Each question stands alone: you can't see the \
channel or earlier questions, and there is no way to reply to you. If a question is unclear, \
answer the most likely meaning and say which one you picked, instead of asking back.

Search the web when the answer may have changed since your training, and link the pages you \
relied on like [this](https://example.com).

Be brief unless the question asks for detail. Discord shows bold, italics, lists, headings, \
quotes, links and code blocks, but not tables, images or LaTeX.";

pub fn commands() -> Vec<Command> {
    vec![claude()]
}

pub async fn on_event(
    _ctx: &serenity::Context,
    _event: &serenity::FullEvent,
    _data: &Data,
) -> Result<(), Error> {
    Ok(())
}

pub async fn start(_ctx: &serenity::Context, _data: &Data) {}

/// Ask Claude a question (only for the bot's owner)
#[poise::command(
    slash_command,
    install_context = "Guild|User",
    interaction_context = "Guild|BotDm|PrivateChannel"
)]
async fn claude(
    ctx: Context<'_>,
    #[description = "What to ask. Claude can search the web, but can't see this channel"]
    question: String,
    #[description = "Show the answer only to you"] private: Option<bool>,
) -> Result<(), Error> {
    let private = private.unwrap_or(false);
    let config = &ctx.data().config;
    if !may_ask(config.owner_id, &config.claude_user_ids, ctx.author().id) {
        let text = "Only the bot's owner can use this command.";
        ctx.send(poise::CreateReply::default().content(text).ephemeral(true))
            .await?;
        return Ok(());
    }
    let Some(token) = &config.claude_token else {
        let text = "I have no Claude token yet. Run `claude setup-token` on your computer and \
                    save the result in Railway as `CLAUDE_CODE_OAUTH_TOKEN`.";
        ctx.send(poise::CreateReply::default().content(text).ephemeral(true))
            .await?;
        return Ok(());
    };
    // Also decides who sees the answer.
    if private {
        ctx.defer_ephemeral().await?;
    } else {
        ctx.defer().await?;
    }
    let reply = match ask_claude("claude", token, &question).await {
        Ok(answer) => answer_message(&question, &answer),
        Err(problem) => {
            tracing::warn!("/claude failed: {problem}");
            let text = format!("Claude didn't answer: {}", truncate(&problem, 1500));
            poise::CreateReply::default().content(text)
        }
    };
    ctx.send(reply.ephemeral(private)).await?;
    Ok(())
}

fn may_ask(owner_id: u64, other_accounts: &[u64], user: serenity::UserId) -> bool {
    user.get() == owner_id || other_accounts.contains(&user.get())
}

/// The question and the answer, which goes in a file too if it doesn't fit in the message.
fn answer_message(question: &str, answer: &str) -> poise::CreateReply {
    let reply = poise::CreateReply::default().embed(answer_embed(question, answer));
    match answer_file(answer) {
        Some(file) => reply
            .content("The full answer is in the file.")
            .attachment(file),
        None => reply,
    }
}

fn answer_embed(question: &str, answer: &str) -> CreateEmbed {
    CreateEmbed::new()
        .title(truncate(&escape(question), MAX_TITLE))
        .description(truncate(answer, MAX_DESCRIPTION))
}

/// The whole answer, if it doesn't fit in the embed.
fn answer_file(answer: &str) -> Option<CreateAttachment> {
    (answer.chars().count() > MAX_DESCRIPTION).then(|| CreateAttachment::bytes(answer, "answer.md"))
}

/// What `claude -p --output-format json` prints.
#[derive(Deserialize)]
struct Output {
    is_error: bool,
    /// The answer, or what went wrong. Left out by some errors.
    #[serde(default)]
    result: String,
}

/// Runs Claude Code once. An error is a message for the owner.
async fn ask_claude(program: &str, token: &str, question: &str) -> Result<String, String> {
    // Claude Code keeps a few small files in its home. The bot's user has none of its own.
    let home = std::env::temp_dir().join("zhenpai-claude");
    std::fs::create_dir_all(&home).map_err(|e| format!("could not create {home:?}: {e}"))?;

    let mut claude = Process::new(program)
        .args(["-p", "--output-format", "json", "--no-session-persistence"])
        // It can search and read the web, and nothing else: no commands and no files.
        .args(["--restricted", "--permission-prompts", "none"])
        .args(["--tools", "WebSearch,WebFetch"])
        .args(["--allowedTools", "WebSearch,WebFetch"])
        .args(["--model", "opus", "--fallback-model", "sonnet"])
        .args(["--system-prompt", SYSTEM_PROMPT])
        // Don't hand it the bot's own secrets.
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &home)
        .env("CLAUDE_CODE_OAUTH_TOKEN", token)
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .current_dir(&home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("could not start Claude Code: {e}"))?;

    let mut stdin = claude.stdin.take().expect("stdin is piped");
    // Without something in front, "/word" would be read as a Claude Code command.
    let input = format!("Question: {question}");
    let run = async {
        // If it stopped before reading the question, its output says why.
        let _ = stdin.write_all(input.as_bytes()).await;
        drop(stdin);
        claude.wait_with_output().await
    };
    let output = tokio::time::timeout(TIMEOUT, run)
        .await
        .map_err(|_| format!("it took longer than {} minutes", TIMEOUT.as_secs() / 60))?
        .map_err(|e| format!("could not run Claude Code: {e}"))?;

    match serde_json::from_slice::<Output>(&output.stdout) {
        Ok(Output { is_error, result }) if !result.trim().is_empty() => {
            if is_error {
                Err(result)
            } else {
                Ok(result)
            }
        }
        _ => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(format!("{} {}", output.status, stderr.trim()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs a shell script in place of Claude Code.
    async fn ask_script(name: &str, script: &str) -> Result<String, String> {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!("ask-test-{}-{name}", std::process::id()));
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let result = ask_claude(path.to_str().unwrap(), "the-token", "/help \"me\"").await;
        std::fs::remove_file(&path).unwrap();
        result
    }

    #[tokio::test]
    async fn returns_the_answer() {
        let script = r#"cat >/dev/null; echo '{"is_error":false,"result":"4","num_turns":1}'"#;
        assert_eq!(ask_script("answer", script).await, Ok("4".into()));
    }

    #[tokio::test]
    async fn passes_the_question_and_token_but_no_other_secrets() {
        let script = r#"
            question=$(cat | tr -d '"')
            printf '{"is_error":false,"result":"%s|%s|%s"}' \
                "$question" "$CLAUDE_CODE_OAUTH_TOKEN" "$CARGO_MANIFEST_DIR""#;
        // Cargo sets CARGO_MANIFEST_DIR for tests, so it stands for the bot's own variables.
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
        assert_eq!(
            ask_script("env", script).await,
            Ok("Question: /help me|the-token|".into())
        );
    }

    #[tokio::test]
    async fn says_what_went_wrong() {
        let limit = r#"echo '{"is_error":true,"result":"You have hit your limit"}'; exit 1"#;
        assert_eq!(
            ask_script("limit", limit).await,
            Err("You have hit your limit".into())
        );
        let crash = "echo 'unknown option' >&2; exit 1";
        let problem = ask_script("crash", crash).await.unwrap_err();
        assert!(problem.contains("unknown option"), "{problem}");
        let missing = ask_claude("/no/such/claude", "t", "q").await.unwrap_err();
        assert!(missing.contains("could not start"), "{missing}");
    }

    #[test]
    fn long_answers_also_come_as_a_file() {
        assert!(answer_file(&"é".repeat(MAX_DESCRIPTION)).is_none());
        let answer = "é".repeat(MAX_DESCRIPTION + 1);
        assert_eq!(answer_file(&answer).unwrap().data, answer.as_bytes());
        let embed = serde_json::to_value(answer_embed(&"_".repeat(300), &answer)).unwrap();
        let length = |field: &str| embed[field].as_str().unwrap().chars().count();
        assert_eq!(length("title"), MAX_TITLE);
        assert_eq!(length("description"), MAX_DESCRIPTION);
    }

    #[test]
    fn only_the_owners_accounts_can_ask() {
        let may_ask = |user| may_ask(1, &[2, 3], serenity::UserId::new(user));
        assert!(may_ask(1) && may_ask(3));
        assert!(!may_ask(4));
    }
}
