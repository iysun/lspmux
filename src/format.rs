use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::document::utf16_end_position;

const FORMAT_TIMEOUT: Duration = Duration::from_secs(10);

pub fn interpolate_argv(argv: &[String], file: Option<&Path>) -> Vec<String> {
    argv.iter()
        .map(|a| match file {
            Some(p) => a.replace("$FILE", &p.to_string_lossy()),
            None => a.clone(),
        })
        .collect()
}

pub fn whole_file_edits(original: &str, formatted: &str) -> Value {
    if original == formatted {
        return json!([]);
    }
    let (line, character) = utf16_end_position(original);
    json!([{
        "range": {
            "start": { "line": 0, "character": 0 },
            "end": { "line": line, "character": character }
        },
        "newText": formatted
    }])
}

pub async fn run(argv: &[String], text: &str, file: Option<&Path>) -> Result<String> {
    anyhow::ensure!(!argv.is_empty(), "empty format argv");
    let argv = interpolate_argv(argv, file);
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(dir) = file
        .and_then(Path::parent)
        .filter(|d| !d.as_os_str().is_empty())
    {
        cmd.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .with_context(|| format!("spawning formatter: {}", argv.join(" ")))?;
    let mut stdin = child.stdin.take().context("formatter stdin")?;
    let payload = text.to_owned();
    tokio::spawn(async move {
        let _ = stdin.write_all(payload.as_bytes()).await;
    });

    let output = tokio::time::timeout(FORMAT_TIMEOUT, child.wait_with_output())
        .await
        .context("formatter timed out")?
        .context("waiting for formatter")?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("{} exited {}: {}", argv[0], output.status, err.trim());
    }
    String::from_utf8(output.stdout).context("formatter stdout is not utf-8")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn interpolate_replaces_file() {
        let argv = interpolate_argv(
            &["shfmt".into(), "-filename".into(), "$FILE".into()],
            Some(Path::new("/tmp/a.sh")),
        );
        assert_eq!(argv, ["shfmt", "-filename", "/tmp/a.sh"]);
    }

    #[test]
    fn no_edit_when_unchanged() {
        assert_eq!(whole_file_edits("a\n", "a\n"), json!([]));
    }

    #[test]
    fn whole_file_range_covers_newline() {
        let edits = whole_file_edits("ab\ncd", "x");
        assert_eq!(edits[0]["range"]["end"]["line"], 1);
        assert_eq!(edits[0]["range"]["end"]["character"], 2);
        assert_eq!(edits[0]["newText"], "x");
    }
}
