//! OpenTelemetry setup shared by `streamctld`, `streamctl` and `streamctl-gui`.
//!
//! Off unless an OTLP endpoint is set in the environment (see [`enabled`]).
//! Spans, logs and metrics go out over OTLP/HTTP, configured entirely by the
//! standard `OTEL_*` variables. Nothing here may break or noticeably slow the
//! app: failures are dropped and flushing on exit is bounded.

mod init;
mod metrics;
pub mod propagation;
#[cfg(feature = "testing")]
pub mod testing;

pub use init::{enabled, enabled_in, init, target_exportable, Guard};
pub use metrics::{metrics, Metrics};

use sha2::{Digest, Sha256};

/// A short stable stand-in for a device serial: the first 8 hex characters
/// of its SHA-256. Telemetry must not carry the raw serial.
pub fn hash_serial(serial: &str) -> String {
    Sha256::digest(serial.as_bytes())
        .iter()
        .take(4)
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_serial_is_8_hex_and_stable() {
        let h = hash_serial("A00DA5091251MF");
        assert_eq!(h.len(), 8);
        assert!(h.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(h, hash_serial("A00DA5091251MF"));
        assert_ne!(h, hash_serial("A00DA5091251MG"));
        assert!(!h.contains("A00DA"));
    }
}
