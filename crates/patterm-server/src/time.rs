use laravel::time::Timestamp;

/// Now as JavaScript's `toISOString` writes it, UTC with milliseconds, which
/// is how every stored time reads.
pub fn now_iso() -> String {
    iso(Timestamp::now())
}

pub fn iso(timestamp: Timestamp) -> String {
    timestamp.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}
