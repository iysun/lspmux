use anyhow::{Context, Result, bail};
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::rpc::Rpc;

pub async fn read_message<R: AsyncBufRead + Unpin>(reader: &mut R) -> Result<Option<Rpc>> {
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .await
            .context("reading LSP header")?;
        if n == 0 {
            return Ok(None);
        }
        let header = line.trim_end_matches(['\r', '\n']);
        if header.is_empty() {
            break;
        }
        let Some((name, value)) = header.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("content-length") {
            content_length = Some(
                value
                    .trim()
                    .parse()
                    .with_context(|| format!("Content-Length: {value}"))?,
            );
        }
    }
    let Some(len) = content_length else {
        bail!("LSP message missing Content-Length");
    };
    let mut buf = vec![0u8; len];
    reader
        .read_exact(&mut buf)
        .await
        .context("reading LSP body")?;
    let value: Value = serde_json::from_slice(&buf).context("parsing LSP JSON")?;
    Ok(Some(Rpc::from_value(value)))
}

pub async fn write_message<W: AsyncWrite + Unpin>(writer: &mut W, msg: &Rpc) -> Result<()> {
    let body = serde_json::to_vec(&msg.raw).context("serializing LSP JSON")?;
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    writer.write_all(header.as_bytes()).await?;
    writer.write_all(&body).await?;
    writer.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::BufReader;

    #[tokio::test]
    async fn roundtrip() {
        let rpc = Rpc::notify("initialized", serde_json::json!({}));
        let mut buf = Vec::new();
        write_message(&mut buf, &rpc).await.unwrap();
        let mut reader = BufReader::new(buf.as_slice());
        let got = read_message(&mut reader).await.unwrap().unwrap();
        assert_eq!(got.method(), Some("initialized"));
    }

    #[tokio::test]
    async fn extra_headers() {
        let body = br#"{"jsonrpc":"2.0","method":"exit"}"#;
        let frame = format!(
            "Content-Type: application/vscode-jsonrpc; charset=utf-8\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            std::str::from_utf8(body).unwrap()
        );
        let mut reader = BufReader::new(frame.as_bytes());
        let got = read_message(&mut reader).await.unwrap().unwrap();
        assert_eq!(got.method(), Some("exit"));
    }
}
