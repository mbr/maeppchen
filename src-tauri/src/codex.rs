use std::{path::Path, process::Stdio, time::Duration};

use serde_json::Value;
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};

use crate::store::Result;

fn command() -> Command {
    // Finder-launched apps may not inherit Homebrew's PATH.
    let executable = [
        "/opt/homebrew/bin/codex",
        "/usr/local/bin/codex",
        "/opt/local/bin/codex",
    ]
    .into_iter()
    .find(|path| Path::new(path).is_file())
    .unwrap_or("codex");
    let mut command = Command::new(executable);
    command
        .env_remove("OPENAI_API_KEY")
        .env_remove("CODEX_API_KEY")
        .env_remove("OPENAI_BASE_URL")
        .env_remove("CODEX_BASE_URL")
        .kill_on_drop(true);
    command
}

fn process_error(error: std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::NotFound {
        "Install Codex CLI, then sign in with codex login.".into()
    } else {
        "Mäppchen could not start Codex CLI.".into()
    }
}

pub async fn check_login() -> Result<()> {
    let result = timeout(
        Duration::from_secs(15),
        command()
            .args(["login", "status"])
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| "Codex CLI took too long to check its login.")?
    .map_err(process_error)?;
    let logged_in_with_chatgpt = [&result.stdout, &result.stderr].into_iter().any(|output| {
        String::from_utf8_lossy(output)
            .lines()
            .any(|line| line.trim() == "Logged in using ChatGPT")
    });
    if !result.status.success() || !logged_in_with_chatgpt {
        return Err("Run codex login in Terminal, choose ChatGPT sign-in, and try again.".into());
    }
    Ok(())
}

fn summary_command(directory: &Path, output: &Path) -> Command {
    let mut command = command();
    command.current_dir(directory).args([
        "-a",
        "never",
        "exec",
        "--ignore-user-config",
        "--ignore-rules",
        "--ephemeral",
        "--skip-git-repo-check",
        "--sandbox",
        "read-only",
        "--color",
        "never",
        "-c",
        "web_search=\"disabled\"",
        "-c",
        "mcp_servers={}",
        "-c",
        "project_doc_max_bytes=0",
        "--json",
    ]);
    for feature in [
        "shell_tool",
        "unified_exec",
        "apps",
        "hooks",
        "memories",
        "multi_agent",
        "multi_agent_v2",
        "browser_use",
        "computer_use",
        "image_generation",
        "skill_search",
    ] {
        command.args(["--disable", feature]);
    }
    command.arg("--output-last-message").arg(output).arg("-");
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    command
}

pub async fn summarize(instruction: &str, input: Value) -> Result<String> {
    let directory = tempfile::Builder::new()
        .prefix("maeppchen-codex-")
        .tempdir()
        .map_err(|_| "Mäppchen could not create a temporary workspace for Codex.")?;
    let output = directory.path().join("summary.json");
    let prompt = format!(
        "{instruction}\nReturn only the JSON object. Work solely from the pull request data below. Do not use tools or read local files.\n\nPull request data (JSON):\n{input}"
    );
    let mut child = summary_command(directory.path(), &output)
        .spawn()
        .map_err(process_error)?;
    // Pipe the entire untrusted diff as data, without putting it in process arguments.
    let status = timeout(Duration::from_secs(120), async {
        let mut stdin = child
            .stdin
            .take()
            .ok_or("Codex CLI input was unavailable.")?;
        // Even if Codex closes stdin early, collect its diagnostic and exit status.
        let input = async {
            let _ = stdin.write_all(prompt.as_bytes()).await;
            drop(stdin);
        };
        let (_, result) = tokio::join!(input, child.wait_with_output());
        result.map_err(|_| "Mäppchen could not read the Codex CLI result.")
    })
    .await
    .map_err(|_| "Codex CLI took too long to finish the summary. Try again.")??;

    if !status.status.success() {
        let diagnostics = String::from_utf8_lossy(&status.stderr).to_ascii_lowercase();
        if diagnostics.contains("unknown feature flag")
            || diagnostics.contains("unexpected argument")
        {
            return Err("This version of Codex CLI does not support Mäppchen's summary mode. Update Codex CLI and try again.".into());
        }
        if diagnostics.contains("usage limit") || diagnostics.contains("rate limit") {
            return Err(
                "Codex reached a usage limit. Try again when your allowance is available.".into(),
            );
        }
        if diagnostics.contains("not logged in") || diagnostics.contains("unauthorized") {
            return Err(
                "Sign in again with codex login in Terminal, then retry the summary.".into(),
            );
        }
        return Err("Codex CLI could not generate the summary. Check your connection and codex login status.".into());
    }

    let metadata = std::fs::metadata(&output).map_err(|_| "Codex CLI did not return a summary.")?;
    if metadata.len() > 256_000 {
        return Err("The Codex CLI summary exceeded the size limit.".into());
    }
    std::fs::read_to_string(output).map_err(|_| "Mäppchen could not read the Codex summary.".into())
}
