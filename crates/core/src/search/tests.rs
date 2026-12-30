use super::*;
use std::fs;
use tempfile::tempdir;

fn query(pattern: &str) -> SearchQuery {
    SearchQuery {
        pattern: pattern.into(),
        ..Default::default()
    }
}

fn spec(replacement: &str) -> ReplaceSpec {
    ReplaceSpec {
        replacement: replacement.into(),
        preserve_case: false,
    }
}

#[test]
fn literal_regex_word_and_utf8_offsets() -> Result<(), SearchError> {
    let text = "α.\r\n章 Foo.foO foobar foo. 张三 🦀\n";
    let mut q = query("foo.");
    let hits = search_in_text(text, &q)?;
    assert_eq!(hits.len(), 2);
    let first = &hits[0];
    assert_eq!(first.line_number, 2);
    assert_eq!(first.line_byte_offset, "α.\r\n".len());
    assert_eq!(&text[first.byte_range.clone()], "Foo.");
    assert_eq!(&first.line_text[first.match_in_preview.clone()], "Foo.");
    q.case_sensitive = true;
    assert_eq!(search_in_text(text, &q)?.len(), 1);
    q = query("foo");
    q.whole_word = true;
    assert_eq!(search_in_text(text, &q)?.len(), 3);
    q.pattern = r"张\p{Han}".into();
    q.use_regex = true;
    let hits = search_in_text(text, &q)?;
    assert_eq!(&text[hits[0].byte_range.clone()], "张三");
    q.pattern = r"🦀$".into();
    assert_eq!(search_in_text(text, &q)?.len(), 1);
    Ok(())
}

#[test]
fn megabyte_line_previews_are_bounded_and_utf8_safe() -> Result<(), SearchError> {
    let padding = "文".repeat(180_000);
    let text = format!("{padding}🦀{padding}");
    let hits = search_in_text(&text, &query("🦀"))?;
    assert_eq!(hits.len(), 1);
    let hit = &hits[0];
    assert!(hit.line_text.len() <= 512);
    assert_eq!(&hit.line_text[hit.match_in_preview.clone()], "🦀");
    assert_eq!(hit.byte_range, padding.len()..padding.len() + 4);
    let mut q = query(".+");
    q.use_regex = true;
    let hits = search_in_text(&text, &q)?;
    assert_eq!(hits[0].byte_range, 0..text.len());
    assert!(hits[0].line_text.len() <= 512);
    assert_eq!(hits[0].match_in_preview, 0..hits[0].line_text.len());
    Ok(())
}

#[test]
fn capture_replacements_and_literal_dollars() -> Result<(), SearchError> {
    let mut q = query(r"(?P<word>第)(\d+)");
    q.use_regex = true;
    let s = spec(r"$2suffix\n$1:$0\t${word}$$");
    assert_eq!(
        replace_in_text("序 第23\r\n", &q, &s)?,
        ("序 23suffix\n第:第23\t第$\r\n".into(), 1)
    );
    assert_eq!(
        replace_in_text("foo", &query("foo"), &s)?,
        (s.replacement, 1)
    );
    q.pattern = r"(?m)^foo$".into();
    assert_eq!(
        replace_in_text("foo\r\nfoo\n", &q, &spec("bar"))?,
        ("bar\r\nbar\n".into(), 2)
    );
    q.pattern = r"foo\n(bar)".into();
    assert_eq!(
        replace_in_text("1\nfoo\nbar!", &q, &spec("$1"))?,
        ("1\nbar!".into(), 1)
    );
    Ok(())
}

#[test]
fn shared_template_expands_identically_in_both_matchers() -> Result<(), SearchError> {
    let mut q = query(r"(?P<name>A)(B)");
    q.use_regex = true;
    let re = regex::Regex::new(&q.pattern).expect("valid pattern");
    let caps = re.captures("AB").expect("matching text");
    for (source, expected) in [
        (r"$0 $1 $2 ${1} ${name} $name", "AB A B A A A"),
        (r"$1suffix${2}tail", "AsuffixBtail"),
        (r"$$ $$1 $$$1", "$ $1 $A"),
        (r"\n\t\\n\\\q", "\n\t\\n\\\\q"),
        (r"${missing}$9", ""),
    ] {
        let mut expanded = String::new();
        caps.expand(&parse_replacement_template(source), &mut expanded);
        assert_eq!(expanded, expected);
        assert_eq!(replace_in_text("AB", &q, &spec(source))?, (expanded, 1));
    }
    Ok(())
}

#[test]
fn preserve_case_applies_after_capture_expansion() -> Result<(), SearchError> {
    assert_eq!(apply_preserve_case("AB", "mix"), "MIX");
    assert_eq!(apply_preserve_case("Ab", "#mIX"), "#Mix");
    assert_eq!(apply_preserve_case("ab", "MIX"), "mix");
    assert_eq!(apply_preserve_case("aB", "mIX"), "mIX");
    assert_eq!(apply_preserve_case("中文", "mIX"), "mIX");
    let mut q = query(r"(A)B");
    q.use_regex = true;
    let mut replacement = spec("$1suffix");
    replacement.preserve_case = true;
    assert_eq!(
        replace_in_text("AB", &q, &replacement)?,
        ("ASUFFIX".into(), 1)
    );
    Ok(())
}

#[test]
fn case_preservation_and_zero_width_replacements() -> Result<(), SearchError> {
    let mut s = spec("bAR");
    s.preserve_case = true;
    assert_eq!(
        replace_in_text("FOO Foo foo fOo", &query("foo"), &s)?,
        ("BAR Bar bar bAR".into(), 4)
    );
    let mut q = query("^");
    q.use_regex = true;
    assert_eq!(
        replace_in_text("汉字\n文", &q, &spec(">"))?,
        (">汉字\n>文".into(), 2)
    );
    Ok(())
}

#[test]
fn cancels_during_walk() -> io::Result<()> {
    let dir = tempdir()?;
    for i in 0..100 {
        fs::write(dir.path().join(format!("{i}.typ")), "find\n".repeat(200))?;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let events = search_workspace(dir.path().into(), query("find"), None, cancel.clone());
    assert!(matches!(events.recv(), Ok(SearchEvent::File(_))));
    let started = Instant::now();
    cancel.store(true, Relaxed);
    assert_eq!(events.into_iter().last(), Some(SearchEvent::Cancelled));
    eprintln!("cancel to stream close: {:?}", started.elapsed());
    Ok(())
}

#[test]
fn checks_cancel_between_reads_without_matching_lines() -> io::Result<()> {
    let (tx, _rx) = unbounded();
    let run = Run {
        tx: Mutex::new(Some(tx)),
        cancel: Arc::default(),
        limit: 10,
        matches: AtomicUsize::new(0),
        files: AtomicUsize::new(0),
        truncated: AtomicBool::new(false),
    };
    let mut chunks = Chunks {
        input: io::repeat(b'x'),
        run: &run,
        hasher: blake3::Hasher::new(),
    };
    let mut buffer = vec![0; 128 * 1024];
    assert_eq!(chunks.read(&mut buffer)?, 64 * 1024);
    run.cancel.store(true, Relaxed);
    assert!(chunks.read(&mut buffer).is_err());
    Ok(())
}

#[test]
fn parallel_500_typst_files() -> io::Result<()> {
    let dir = tempdir()?;
    let content = "= 章节\n中文术语 $x^2 + y^2 = z^2$\n".repeat(20);
    for i in 0..500 {
        let chapter = dir.path().join(format!("chapter-{}", i / 25));
        if i % 25 == 0 {
            fs::create_dir(&chapter)?;
        }
        fs::write(chapter.join(format!("file-{i}.typ")), &content)?;
    }
    let started = Instant::now();
    let events = search_workspace(dir.path().into(), query("术语"), None, Arc::default());
    let mut batches = 0;
    for event in events {
        match event {
            SearchEvent::File(file) => {
                assert_eq!(file.matches.len(), 20);
                batches += 1;
            }
            SearchEvent::Completed {
                total_files: 500,
                total_matches: 10_000,
                truncated: false,
                ..
            } => {
                assert_eq!(batches, 500);
                eprintln!(
                    "500 Typst files, 10000 matches: {:.2} ms",
                    started.elapsed().as_secs_f64() * 1000.
                );
                return Ok(());
            }
            other => panic!("unexpected event {other:?}"),
        }
    }
    panic!("missing completion")
}
