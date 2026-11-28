use std::process::Stdio;

use anyhow::{Context, Result};
use tokio::io::BufReader;
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

use crate::rpc::Rpc;
use crate::stdio::{read_message, write_message};

pub struct Spawned {
    pub name: String,
    pub stdin: mpsc::UnboundedSender<Rpc>,
    pub child: Child,
}

pub enum UpstreamEvent {
    Message { name: String, msg: Rpc },
    Closed { name: String },
}

pub fn spawn(
    name: String,
    argv: &[String],
    events: mpsc::UnboundedSender<UpstreamEvent>,
) -> Result<Spawned> {
    if argv.is_empty() {
        anyhow::bail!("empty argv for server {name}");
    }
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .with_context(|| format!("spawning {name}: {}", argv.join(" ")))?;

    let mut stdin = child.stdin.take().context("child stdin")?;
    let stdout = child.stdout.take().context("child stdout")?;
    let stderr = child.stderr.take().context("child stderr")?;

    let (tx, mut rx) = mpsc::unbounded_channel::<Rpc>();
    let write_name = name.clone();
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if let Err(err) = write_message(&mut stdin, &msg).await {
                tracing::warn!(server = %write_name, %err, "failed writing to upstream");
                break;
            }
        }
    });

    let read_name = name.clone();
    let events_out = events.clone();
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout);
        loop {
            match read_message(&mut reader).await {
                Ok(Some(msg)) => {
                    if events_out
                        .send(UpstreamEvent::Message {
                            name: read_name.clone(),
                            msg,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                Ok(None) => break,
                Err(err) => {
                    tracing::warn!(server = %read_name, %err, "upstream stdout closed");
                    break;
                }
            }
        }
        let _ = events_out.send(UpstreamEvent::Closed { name: read_name });
    });

    let err_name = name.clone();
    tokio::spawn(async move {
        use tokio::io::AsyncBufReadExt;
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            tracing::info!(server = %err_name, "{line}");
        }
    });

    Ok(Spawned {
        name,
        stdin: tx,
        child,
    })
}
