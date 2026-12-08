//! Set a clock to this machine's local time:
//!
//!     cargo run -p ws604 --example sync_time -- clock.example.com

use ws604::Ws604Client;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let host = std::env::args().nth(1).ok_or("usage: sync_time <host>")?;
    let now = chrono::Local::now().naive_local();
    Ws604Client::new(&host)?.set_time(now).await?;
    println!("set {host} to {now}");
    Ok(())
}
