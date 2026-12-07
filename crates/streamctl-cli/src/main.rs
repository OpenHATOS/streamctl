use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use streamctl_core::{Config, KeySource, Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

#[derive(Parser)]
#[command(name = "streamctl", version, about = "Control the streamctl daemon")]
struct Cli {
    /// Daemon socket (default: $XDG_RUNTIME_DIR/streamctl.sock)
    #[arg(long, global = true)]
    socket: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show daemon and deck status
    Status,
    /// Send a config file to the daemon, replacing the whole deck setup
    Apply {
        #[arg(default_value = "streamctl.toml")]
        file: PathBuf,
        /// Keep running; re-apply whenever the file or an image it uses changes
        #[arg(short, long)]
        watch: bool,
    },
    /// Check a config file without sending it
    Validate {
        #[arg(default_value = "streamctl.toml")]
        file: PathBuf,
    },
    /// Print the config the daemon is running, as TOML
    Dump,
    /// Set deck brightness (0-100), temporarily
    Brightness { percent: u8 },
    /// Set one key to a colour or image, temporarily (use `apply` for the real setup)
    SetKey {
        key: u8,
        /// Hex colour such as #ff8800
        #[arg(long, conflicts_with = "image", required_unless_present = "image")]
        color: Option<String>,
        #[arg(long)]
        image: Option<PathBuf>,
    },
    /// Blank one key, or all keys with no argument, temporarily
    Clear { key: Option<u8> },
    /// Print button events as they happen
    Watch,
}

/// Open a connection, send one request, return the reader for the replies.
async fn connect(socket: &Option<PathBuf>, req: &Request) -> Result<tokio::io::Lines<BufReader<tokio::net::unix::OwnedReadHalf>>> {
    let path = match socket {
        Some(p) => p.clone(),
        None => streamctl_core::socket_path()?,
    };
    let stream = UnixStream::connect(&path)
        .await
        .with_context(|| format!("cannot reach streamctld at {} (is it running?)", path.display()))?;
    let (r, mut w) = stream.into_split();
    let mut line = serde_json::to_vec(req)?;
    line.push(b'\n');
    w.write_all(&line).await?;
    // Dropping `w` here would half-close the socket; the daemon handles that fine,
    // but keep it alive for subscriptions by leaking into a task.
    tokio::spawn(async move {
        let _w = w;
        std::future::pending::<()>().await
    });
    Ok(BufReader::new(r).lines())
}

async fn call(socket: &Option<PathBuf>, req: &Request) -> Result<Response> {
    let mut lines = connect(socket, req).await?;
    let line = lines.next_line().await?.context("daemon closed the connection")?;
    Ok(serde_json::from_str(&line)?)
}

fn load_config(file: &Path) -> Result<Config> {
    let text = std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let mut config = Config::from_toml(&text).with_context(|| file.display().to_string())?;
    let dir = std::fs::canonicalize(file)?.parent().map(Path::to_path_buf).unwrap_or_default();
    config.resolve_paths(&dir);
    Ok(config)
}

fn print(resp: Response) -> Result<()> {
    match resp {
        Response::Ok => {}
        Response::Error { message } => bail!(message),
        Response::Applied { changes } if changes.is_empty() => println!("applied (no changes)"),
        Response::Applied { changes } => {
            println!("applied:");
            for c in changes {
                println!("  {c}");
            }
        }
        Response::Config { config } => print!("{}", config.to_toml()),
        Response::Status { version, device } => {
            println!("streamctld {version}");
            match device {
                Some(d) => println!("deck: {} ({}), {} keys ({}x{})", d.model, d.serial, d.key_count, d.columns, d.rows),
                None => println!("deck: not connected"),
            }
        }
        Response::Event(ev) => println!("{}", serde_json::to_string(&ev)?),
    }
    Ok(())
}

fn mtimes(paths: &[PathBuf]) -> Vec<Option<SystemTime>> {
    paths.iter().map(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok()).collect()
}

async fn apply_once(socket: &Option<PathBuf>, file: &Path) -> Result<Vec<PathBuf>> {
    let config = load_config(file)?;
    let mut watched: Vec<PathBuf> = vec![file.to_path_buf()];
    watched.extend(config.image_paths().map(Path::to_path_buf));
    print(call(socket, &Request::Apply { config }).await?)?;
    Ok(watched)
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let socket = cli.socket;

    let req = match cli.command {
        Command::Validate { file } => {
            let c = load_config(&file)?;
            println!("{}: ok ({} keys configured)", file.display(), c.keys.len());
            return Ok(());
        }
        Command::Apply { file, watch: false } => {
            apply_once(&socket, &file).await?;
            return Ok(());
        }
        Command::Apply { file, watch: true } => {
            let mut watched = vec![file.clone()];
            loop {
                match apply_once(&socket, &file).await {
                    Ok(w) => watched = w,
                    // Keep watching: the point is to fix the file and save again.
                    Err(e) => eprintln!("error: {e:#}"),
                }
                let before = mtimes(&watched);
                while mtimes(&watched) == before {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                // Let editors finish writing before reading.
                tokio::time::sleep(Duration::from_millis(100)).await;
                println!("--- change detected");
            }
        }
        Command::Status => Request::Status,
        Command::Dump => Request::GetConfig,
        Command::Brightness { percent } => Request::SetBrightness { percent },
        Command::SetKey { key, color, image } => {
            let source = match (color, image) {
                (Some(c), _) => {
                    let (r, g, b) = streamctl_core::parse_color(&c).context("colour must look like #ff8800")?;
                    KeySource::Color { r, g, b }
                }
                (None, Some(p)) => KeySource::Image { path: std::fs::canonicalize(&p).with_context(|| p.display().to_string())? },
                (None, None) => unreachable!("clap requires one"),
            };
            Request::SetKey { key, source }
        }
        Command::Clear { key: Some(key) } => Request::ClearKey { key },
        Command::Clear { key: None } => Request::ClearAll,
        Command::Watch => Request::Subscribe,
    };

    if matches!(req, Request::Subscribe) {
        let mut lines = connect(&socket, &req).await?;
        while let Some(line) = lines.next_line().await? {
            print(serde_json::from_str(&line)?)?;
        }
    } else {
        print(call(&socket, &req).await?)?;
    }
    Ok(())
}
