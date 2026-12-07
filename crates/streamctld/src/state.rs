use std::collections::BTreeMap;

use elgato_streamdeck::AsyncStreamDeck;
use image::{DynamicImage, RgbImage};
use streamctl_core::{DeviceInfo, Event};
use tokio::sync::{broadcast, Mutex};

/// Everything the daemon knows. Lives behind one lock so that applying a
/// command and (re)applying the saved layout after a reconnect never interleave.
#[derive(Default)]
pub struct Inner {
    pub brightness: u8,
    /// Desired key contents, redrawn whenever the deck (re)connects.
    pub keys: BTreeMap<u8, DynamicImage>,
    /// The connected deck, if any.
    pub device: Option<(AsyncStreamDeck, DeviceInfo)>,
}

pub struct Shared {
    pub inner: Mutex<Inner>,
    pub events: broadcast::Sender<Event>,
}

impl Shared {
    pub fn new() -> Self {
        let (events, _) = broadcast::channel(64);
        Self {
            inner: Mutex::new(Inner { brightness: 50, ..Default::default() }),
            events,
        }
    }
}

pub fn solid(r: u8, g: u8, b: u8) -> DynamicImage {
    // The driver resizes to the key size, so a tiny image is enough.
    DynamicImage::ImageRgb8(RgbImage::from_pixel(8, 8, image::Rgb([r, g, b])))
}
