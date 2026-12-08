//! Press buttons on a clock, for exploring what they do:
//!
//!     cargo run -p ws604 --example button -- clock.example.com mode_plus play_pause
//!
//! Buttons are sent 400 ms apart. Names: mute on_off 0-9 back colon m1-m4
//! mode_minus mode_plus fmt_12_24 num_minus num_plus play_pause.

use std::time::Duration;

use ws604::{Button, Ws604Client};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let host = args.next().ok_or("usage: button <host> <button>...")?;
    let buttons: Vec<Button> = args.map(|a| a.parse()).collect::<Result<_, _>>()?;
    if buttons.is_empty() {
        return Err("usage: button <host> <button>...".into());
    }
    let client = Ws604Client::new(&host)?;
    for (i, b) in buttons.iter().enumerate() {
        if i > 0 {
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        client.send_button(*b).await?;
        println!("sent {b:?}");
    }
    Ok(())
}
