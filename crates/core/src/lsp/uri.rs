//! File URIs only. Never resolve a remote authority or interpret query strings.
use super::*;
use std::fmt::Write;

pub(super) fn uri(path: &Path) -> Result<String> {
    let normal = crate::paths::normal(path);
    let raw = normal
        .to_str()
        .filter(|_| normal.is_absolute())
        .ok_or_else(|| protocol("Expected absolute UTF-8 path"))?;
    #[cfg(windows)]
    let raw = &raw.replace('\\', "/");
    let mut out = String::from("file://");
    if !raw.starts_with('/') {
        out.push('/');
    }
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~:".contains(&byte) {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    Ok(out)
}

pub(super) fn path(uri: &str) -> Result<PathBuf> {
    let raw = uri
        .strip_prefix("file://")
        .filter(|s| s.starts_with('/') && !s.contains(['?', '#']))
        .ok_or_else(|| protocol("Expected a local file URI"))?;
    let mut bytes = raw.bytes();
    let mut path = Vec::with_capacity(raw.len());
    while let Some(mut b) = bytes.next() {
        if b == b'%' {
            let mut hex = || {
                bytes
                    .next()
                    .and_then(|b| (b as char).to_digit(16))
                    .ok_or_else(|| protocol("Invalid escaped URI"))
            };
            b = (hex()? * 16 + hex()?) as u8;
        }
        if b == 0 {
            return Err(protocol("NUL in file URI"));
        }
        path.push(b);
    }
    let text = String::from_utf8(path).map_err(protocol)?;
    #[cfg(windows)]
    let text = if text.as_bytes().get(2) == Some(&b':') {
        &text[1..]
    } else {
        &text
    }
    .replace('/', "\\");
    let path = PathBuf::from(text);
    if !path.is_absolute() {
        return Err(protocol("Relative file URI"));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn escaped_file_paths() {
        let file = std::env::temp_dir().join("中 % #🙂.typ");
        let encoded = uri(&file).unwrap();
        assert!(!encoded.contains([' ', '#']));
        assert_eq!(path(&encoded).unwrap(), file);
        assert!(path("file:///bad%0").is_err());
        assert!(path("https://remote/file").is_err());
    }
}
