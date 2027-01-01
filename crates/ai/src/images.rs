use crate::{AiError, ProtocolKind};
use serde_json::{Value, json};
use std::fmt;
use std::path::{PathBuf, absolute};

const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Image bytes captured when attaching a file to a prompt.
#[derive(Clone, PartialEq, Eq)]
pub struct ImageAttachment {
    pub mime_type: String,
    pub bytes: Vec<u8>,
    pub name: Option<String>,
    /// When available, a harness may load the image through this local path.
    pub local_path: Option<PathBuf>,
}

impl ImageAttachment {
    /// Check the declared MIME type and require 1 byte to 10 MiB of data.
    pub fn validate(&self) -> Result<(), AiError> {
        if !matches!(
            self.mime_type.as_str(),
            "image/png" | "image/jpeg" | "image/webp" | "image/gif"
        ) || self.bytes.is_empty()
            || self.bytes.len() > MAX_IMAGE_BYTES
        {
            return Err(AiError::InvalidImage);
        }
        Ok(())
    }
}

impl fmt::Debug for ImageAttachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImageAttachment")
            .field("byte_len", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

/// Validate the entire batch before appending any protocol input.
/// Run on a session worker because the App Server transport checks local paths.
pub(crate) fn append(
    input: &mut Vec<Value>,
    images: Vec<ImageAttachment>,
    supported: bool,
    protocol: ProtocolKind,
) -> Result<(), AiError> {
    if images.is_empty() {
        return Ok(());
    }
    if !supported || protocol == ProtocolKind::Cli {
        return Err(AiError::ImagesUnsupported);
    }
    for image in &images {
        image.validate()?;
    }

    input.reserve(images.len());
    for image in images {
        let ImageAttachment {
            mime_type,
            bytes,
            local_path,
            ..
        } = image;
        let content = if protocol == ProtocolKind::Acp {
            let mut data = String::with_capacity(bytes.len().div_ceil(3) * 4);
            push_base64(&mut data, bytes);
            let mut content = json!({ "type": "image" });
            content["data"] = Value::String(data);
            content["mimeType"] = Value::String(mime_type);
            content
        } else if let Some(path) = local_path.and_then(local_image_path) {
            let mut content = json!({ "type": "localImage" });
            content["path"] = Value::String(path);
            content
        } else {
            let mut url = String::with_capacity(
                "data:;base64,".len() + mime_type.len() + bytes.len().div_ceil(3) * 4,
            );
            url.push_str("data:");
            url.push_str(&mime_type);
            url.push_str(";base64,");
            push_base64(&mut url, bytes);
            let mut content = json!({ "type": "image" });
            content["url"] = Value::String(url);
            content
        };
        input.push(content);
    }
    Ok(())
}

fn local_image_path(mut path: PathBuf) -> Option<String> {
    if path.is_relative() {
        // Check the same absolute path the peer will receive, regardless of its cwd.
        let Ok(resolved) = absolute(&path) else {
            return None;
        };
        path = resolved;
    }
    let Some(utf8) = path.to_str() else {
        // A path the protocol cannot represent falls back to the captured bytes.
        return None;
    };
    path.is_file().then(|| utf8.to_owned())
}

fn push_base64(output: &mut String, bytes: Vec<u8>) {
    let mut push = |index: u8| output.push(char::from(BASE64_ALPHABET[usize::from(index)]));
    let (chunks, remainder) = bytes.as_chunks::<3>();
    for &[first, second, third] in chunks {
        push(first >> 2);
        push(((first & 3) << 4) | (second >> 4));
        push(((second & 15) << 2) | (third >> 6));
        push(third & 63);
    }
    match remainder {
        [first] => {
            push(first >> 2);
            push((first & 3) << 4);
            output.push_str("==");
        }
        [first, second] => {
            push(first >> 2);
            push(((first & 3) << 4) | (second >> 4));
            push((second & 15) << 2);
            output.push('=');
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn image() -> ImageAttachment {
        ImageAttachment {
            mime_type: "image/png".into(),
            bytes: b"foo".to_vec(),
            name: None,
            local_path: None,
        }
    }

    #[test]
    fn validates_size_boundaries() {
        let mut image = image();
        image.bytes.clear();
        assert_eq!(image.validate(), Err(AiError::InvalidImage));
        image.bytes.push(0);
        assert_eq!(image.validate(), Ok(()));
        image.bytes.resize(MAX_IMAGE_BYTES, 0);
        assert_eq!(image.validate(), Ok(()));
        image.bytes.push(0);
        assert_eq!(image.validate(), Err(AiError::InvalidImage));
    }

    #[test]
    fn requires_an_exact_supported_mime_type() {
        let mut image = image();
        for mime in ["image/png", "image/jpeg", "image/webp", "image/gif"] {
            image.mime_type = mime.into();
            assert_eq!(image.validate(), Ok(()));
        }
        for mime in [
            "",
            "image/jpg",
            "image/svg+xml",
            "IMAGE/PNG",
            "image/png ",
            "image/png; charset=utf-8",
        ] {
            image.mime_type = mime.into();
            assert_eq!(image.validate(), Err(AiError::InvalidImage));
        }
    }

    #[test]
    fn base64_matches_rfc_4648_vectors_and_standard_alphabet() {
        for (raw, expected) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            let mut output = String::new();
            push_base64(&mut output, raw.as_bytes().to_vec());
            assert_eq!(output, expected);
        }
        let mut output = String::new();
        push_base64(&mut output, vec![251, 255, 239]);
        assert_eq!(output, "+//v");
    }

    #[test]
    fn debug_omits_image_bytes_and_file_metadata() {
        let mut image = image();
        image.name = Some("private-name".into());
        image.local_path = Some("private-path".into());
        image.mime_type = "data:image/png;base64,Zm9v".into();
        let debug = format!("{image:?}");
        assert!(debug.contains("byte_len: 3"));
        assert!(!debug.contains("[102, 111, 111]"));
        assert!(!debug.contains("foo"));
        assert!(!debug.contains("Zm9v"));
        assert!(!debug.contains("data:image"));
        assert!(!debug.contains("private-"));
    }

    #[test]
    fn acp_appends_inline_data_without_consulting_the_path() {
        let mut image = image();
        image.local_path = Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"));
        let prompt = json!({ "type": "text", "text": "prompt" });
        let mut input = vec![prompt.clone()];
        assert_eq!(
            append(&mut input, vec![image], true, ProtocolKind::Acp),
            Ok(())
        );
        assert_eq!(
            input,
            [
                prompt,
                json!({ "type": "image", "data": "Zm9v", "mimeType": "image/png" })
            ]
        );
    }

    #[test]
    fn app_server_uses_existing_file_and_encodes_other_images_inline() {
        let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let path = crate_dir.join("Cargo.toml");
        let images = vec![
            ImageAttachment {
                local_path: Some(path.clone()),
                ..image()
            },
            ImageAttachment {
                local_path: Some(crate_dir.into()),
                ..image()
            },
            ImageAttachment {
                local_path: Some(path.join("missing.png")),
                ..image()
            },
            image(),
        ];
        let mut input = Vec::new();
        assert_eq!(
            append(&mut input, images, true, ProtocolKind::AppServerJsonl),
            Ok(())
        );
        let inline = json!({ "type": "image", "url": "data:image/png;base64,Zm9v" });
        assert_eq!(
            input,
            [
                json!({ "type": "localImage", "path": path.to_str().expect("UTF-8 test path") }),
                inline.clone(),
                inline.clone(),
                inline,
            ]
        );
    }

    #[test]
    fn app_server_sends_relative_files_as_absolute_paths() -> std::io::Result<()> {
        let relative = PathBuf::from("Cargo.toml");
        let expected = std::env::current_dir()?.join(&relative);
        let image = ImageAttachment {
            local_path: Some(relative),
            ..image()
        };
        let mut input = Vec::new();
        assert_eq!(
            append(&mut input, vec![image], true, ProtocolKind::AppServerJsonl),
            Ok(())
        );
        assert_eq!(
            input,
            [json!({ "type": "localImage", "path": expected.to_str().expect("UTF-8 test path") })]
        );
        Ok(())
    }

    #[test]
    fn unsupported_transports_reject_images_before_validation() {
        for (supported, protocol) in [
            (false, ProtocolKind::Acp),
            (false, ProtocolKind::AppServerJsonl),
            (true, ProtocolKind::Cli),
        ] {
            let prompt = json!({ "type": "text", "text": "prompt" });
            let mut input = vec![prompt.clone()];
            assert_eq!(append(&mut input, Vec::new(), supported, protocol), Ok(()));
            let mut invalid = image();
            invalid.bytes.clear();
            assert_eq!(
                append(&mut input, vec![invalid], supported, protocol),
                Err(AiError::ImagesUnsupported)
            );
            assert_eq!(input, [prompt]);
        }
    }

    #[test]
    fn invalid_attachment_leaves_all_input_unchanged() {
        for protocol in [ProtocolKind::Acp, ProtocolKind::AppServerJsonl] {
            let prompt = json!({ "type": "text", "text": "prompt" });
            let mut input = vec![prompt.clone()];
            let mut invalid = image();
            invalid.mime_type = "image/svg+xml".into();
            assert_eq!(
                append(&mut input, vec![image(), invalid], true, protocol),
                Err(AiError::InvalidImage)
            );
            assert_eq!(input, [prompt]);
        }
    }
}
