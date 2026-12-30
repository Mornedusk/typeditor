//! Binary units shared by metadata, cache counters and performance samples.
const MIB: u64 = 1 << 20;
pub(super) fn format_mib(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / MIB as f64)
}

pub(super) fn format_bytes(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..MIB => format!("{:.1} KiB", bytes as f64 / 1024.),
        _ if bytes < 1 << 30 => format_mib(bytes),
        _ if bytes < 1 << 40 => format!("{:.2} GiB", bytes as f64 / (1_u64 << 30) as f64),
        _ => format!("{:.2} TiB", bytes as f64 / (1_u64 << 40) as f64),
    }
}

#[test]
fn binary_boundaries() {
    assert_eq!(format_bytes(1023), "1023 B");
    assert_eq!(format_bytes(1024), "1.0 KiB");
    assert_eq!(format_bytes(MIB), format_mib(MIB));
    assert_eq!(format_bytes(1 << 30), "1.00 GiB");
    assert_eq!(format_bytes(1 << 40), "1.00 TiB");
}
