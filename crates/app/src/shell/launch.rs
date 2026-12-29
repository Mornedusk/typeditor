use super::*;
use std::{ffi::OsString, io};

pub(super) enum Open {
    Path(PathBuf),
    Exact(ProjectConfig),
}

enum Launch {
    Desktop(Option<Open>),
    Headless(ProjectConfig),
}

fn usage() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "typeditor [path] | typeditor [--headless] --root <dir> --main <file>",
    )
}

fn parse(args: impl IntoIterator<Item = OsString>) -> io::Result<Launch> {
    let mut args = args.into_iter();
    let (mut root, mut main, mut positional) = (None, None, None);
    let mut headless = false;
    while let Some(arg) = args.next() {
        if arg == "--headless" && !headless {
            headless = true;
        } else if arg == "--root" && root.is_none() || arg == "--main" && main.is_none() {
            let value = args
                .next()
                .filter(|v| !v.is_empty() && !v.to_string_lossy().starts_with("--"))
                .ok_or_else(usage)?;
            if arg == "--root" {
                root = Some(PathBuf::from(value));
            } else {
                main = Some(PathBuf::from(value));
            }
        } else if arg == "--" && positional.is_none() {
            positional = Some(PathBuf::from(args.next().ok_or_else(usage)?));
            if args.next().is_some() {
                return Err(usage());
            }
            break;
        } else if !arg.to_string_lossy().starts_with("--") && positional.is_none() {
            positional = Some(PathBuf::from(arg));
        } else {
            return Err(usage());
        }
    }
    match (root, main, positional) {
        (None, None, path) if !headless => Ok(Launch::Desktop(path.map(Open::Path))),
        (Some(root), Some(main), None) => {
            let root = std::path::absolute(root)?;
            let main = if main.is_absolute() {
                main.strip_prefix(&root).map_err(|_| usage())?.to_owned()
            } else {
                main
            };
            if main.as_os_str().is_empty()
                || main.components().any(|c| {
                    !matches!(
                        c,
                        std::path::Component::Normal(_) | std::path::Component::CurDir
                    )
                })
            {
                return Err(usage());
            }
            let config = ProjectConfig::new(root, main);
            Ok(if headless {
                Launch::Headless(config)
            } else {
                Launch::Desktop(Some(Open::Exact(config)))
            })
        }
        _ => Err(usage()),
    }
}

/// The headless branch deliberately never initializes a window or a logger
/// that could interleave output with the JSONL protocol.
pub fn run_cli(args: impl IntoIterator<Item = OsString>) -> gpui::Result<()> {
    match parse(args)? {
        Launch::Desktop(open) => run_desktop(open, |_| {}),
        Launch::Headless(config) => headless::serve(
            config,
            &Settings::load(),
            io::stdin().lock(),
            io::stdout().lock(),
        )?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Launch, Open, OsString, Path, io};
    #[test]
    fn launch_forms_preserve_paths_and_disallow_ambiguous_targets() -> io::Result<()> {
        let parse = |args: &[&str]| super::parse(args.iter().map(OsString::from));
        assert!(matches!(parse(&[])?, Launch::Desktop(None)));
        assert!(
            matches!(parse(&["章 节.typ"])?,Launch::Desktop(Some(Open::Path(p))) if p==Path::new("章 节.typ"))
        );
        let Launch::Desktop(Some(Open::Exact(c))) =
            parse(&["--root", ".", "--main", "src/main.typ"])?
        else {
            panic!()
        };
        assert!(c.root.is_absolute());
        assert_eq!(c.main, Path::new("src/main.typ"));
        assert!(
            matches!(parse(&["--main","src/main.typ","--headless","--root","."])?,Launch::Headless(v) if v==c)
        );
        for args in [
            &["--headless"][..],
            &["--root", "."],
            &["x", "y"],
            &["--headless", "--root", ".", "--main", "../escape.typ"],
            &["--root", "a", "--main", "x", "z"],
            &["--unknown"],
        ] {
            assert!(parse(args).is_err());
        }
        Ok(())
    }
}
