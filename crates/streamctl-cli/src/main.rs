use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use streamctl_core::{KeySource, Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

#[derive(Parser)]
#[command(name = "streamctl", version, about = "Control the streamctl daemon")]
struct Cli {
    /// Daemon socket (default: $XDG_RUNTIME_DIR/streamctl.sock)
    #[arg(long)]
    socket: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show daemon and deck status
    Status,
    /// Set deck brightness (0-100)
    Brightness { percent: u8 },
    /// Set a key to a colour (RRGGBB hex) or an image file
    SetKey {
        key: u8,
        /// Hex colour such as ff8800
        #[arg(long, conflicts_with = "image", required_unless_present = "image")]
        color: Option<String>,
        #[arg(long)]
        image: Option<PathBuf>,
    },
    /// Clear one key, or all keys with no argument
    Clear { key: Option<u8> },
    /// Print button events as they happen
    Watch,
}

fn parse_color(s: &str) -> Result<KeySource> {
    let s = s.trim_start_matches('#');
    if s.len() != 6 {
        bail!("colour must be 6 hex digits, e.g. ff8800");
    }
    let v = u32::from_str_radix(s, 16).context("colour must be hex")?;
    Ok(KeySource::Color { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8 })
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let path = match cli.socket {
        Some(p) => p,
        None => streamctl_core::socket_path()?,
    };
    let stream = UnixStream::connect(&path)
        .await
        .with_context(|| format!("cannot reach streamctld at {} (is it running?)", path.display()))?;
    let (r, mut w) = stream.into_split();
    let mut lines = BufReader::new(r).lines();

    let req = match cli.command {
        Command::Status => Request::Status,
        Command::Brightness { percent } => Request::SetBrightness { percent },
        Command::SetKey { key, color, image } => {
            let source = match (color, image) {
                (Some(c), _) => parse_color(&c)?,
                (None, Some(p)) => KeySource::Image { path: std::fs::canonicalize(&p).with_context(|| p.display().to_string())? },
                (None, None) => unreachable!("clap requires one"),
            };
            Request::SetKey { key, source }
        }
        Command::Clear { key: Some(key) } => Request::ClearKey { key },
        Command::Clear { key: None } => Request::ClearAll,
        Command::Watch => Request::Subscribe,
    };
    let watch = matches!(req, Request::Subscribe);

    let mut line = serde_json::to_vec(&req)?;
    line.push(b'\n');
    w.write_all(&line).await?;

    while let Some(line) = lines.next_line().await? {
        match serde_json::from_str::<Response>(&line)? {
            Response::Ok => {}
            Response::Error { message } => bail!(message),
            Response::Status { version, device } => {
                println!("streamctld {version}");
                match device {
                    Some(d) => println!("deck: {} ({}), {} keys ({}x{})", d.model, d.serial, d.key_count, d.columns, d.rows),
                    None => println!("deck: not connected"),
                }
            }
            Response::Event(ev) => println!("{}", serde_json::to_string(&ev)?),
        }
        if !watch {
            break;
        }
    }
    Ok(())
}
