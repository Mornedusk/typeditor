#![cfg(feature = "headless")]

//! Exercise the shared project, IDE and export leases across an unsaved edit,
//! a failed compile and recovery, using the actual production services.
use std::{error::Error, fs, sync::Arc, time::Duration};
use typeditor_core::{compiler::Compiler, contracts::*, vfs::Vfs};
use typeditor_export::{
    contracts::{ExportFormat, ExportJobRequest, ExportOutcome, ExportVersion},
    engine::{ExportEngine, ExportError},
};

const WAIT: Duration = Duration::from_secs(60);

#[test]
fn chapter_edits_keep_the_entry_and_export_bound_to_the_displayed_revision()
-> Result<(), Box<dyn Error>> {
    let project = tempfile::tempdir()?;
    let root = project.path();
    fs::write(root.join("main.typ"), "#include \"chapter.typ\"")?;
    let path = root.join("chapter.typ");
    fs::write(&path, "Original")?;
    fs::write(root.join("notes.typ"), "Notes")?;
    let vfs = Arc::new(Vfs::new(ProjectConfig::new(root, "main.typ"))?);
    let chapter = vfs.file_id("chapter.typ")?;
    let notes = vfs.file_id("notes.typ")?;
    let compiler = Compiler::new(vfs.clone())?;
    let wake = compiler.subscribe();
    let compile = |id, trigger| -> Result<Arc<BuildPublication>, Box<dyn Error>> {
        compiler.request(id, trigger)?;
        wake.recv_timeout(WAIT)?;
        let publication = compiler.latest().ok_or("missing publication")?;
        assert_eq!(publication.id, id);
        Ok(publication)
    };
    let first = compile(vfs.build_id(), BuildTrigger::Initial)?;
    assert_eq!(first.outcome, CompileOutcome::Success);
    assert!(first.source_map.contains_key(&chapter));
    assert!(!first.source_map.contains_key(&notes));

    let replace = |id, text: &str| -> Result<BuildId, Box<dyn Error>> {
        let (base_rev, source) = vfs.source(id)?;
        Ok(vfs.apply_edit(EditTxn {
            id,
            base_rev,
            new_rev: FileRev(base_rev.0 + 1),
            range_utf8: 0..source.text().len(),
            inserted: text.into(),
            rope_snapshot: Some(Rope::from_str(text)),
        })?)
    };
    // An open, unrelated buffer gets IDE support without rebuilding the book.
    assert_eq!(replace(notes, "#calc.sq")?, first.id);
    let completions = compiler.complete(
        CursorQuery {
            build_id: first.id,
            query_id: 1,
            file_id: notes,
            rev: FileRev(1),
            byte_offset: 8,
        },
        true,
    )?;
    assert!(completions.iter().any(|item| item.label == "sqrt"));
    assert!(wake.is_empty());

    let text = "First\n#pagebreak()\n= Second";
    let updated = compile(replace(chapter, text)?, BuildTrigger::Edit)?;
    let lease = compiler.ide_lease(updated.id, updated.sequence)?;
    assert_eq!(lease.world.main(), vfs.main());
    assert_eq!(lease.world.file(chapter)?.as_slice(), text.as_bytes());
    assert_eq!(lease.snapshot.pages.len(), 2);
    let cursor = CursorQuery {
        build_id: updated.id,
        query_id: 2,
        file_id: chapter,
        rev: FileRev(1),
        byte_offset: text.find("Second").ok_or("missing test heading")? + 2,
    };
    let mut position = compiler
        .jump_from_cursor(cursor)?
        .into_iter()
        .next()
        .ok_or("heading did not resolve to a position")?;
    assert_eq!(position.page_1based, 2);
    position.x_pt += 0.1;
    position.y_pt -= 1.;
    let click = compiler.jump_from_click(ClickQuery {
        sequence: lease.snapshot.sequence,
        build_id: updated.id,
        query_id: 3,
        view_epoch: ViewEpoch(1),
        position,
    })?;
    assert!(matches!(click, JumpTarget::File {
        file_id, byte_offset, line: 2, col: 4, ..
    } if file_id == chapter && byte_offset == cursor.byte_offset));

    let failed = compile(replace(chapter, "#unknown_symbol")?, BuildTrigger::Edit)?;
    assert_eq!(failed.outcome, CompileOutcome::Failure);
    assert_eq!(failed.source_map[&chapter].rev, FileRev(2));
    assert!(
        failed
            .last_success
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, &lease.snapshot))
    );
    let output = root.join("reading.pdf");
    let mut request = ExportJobRequest {
        job_id: 1,
        snapshot: lease.snapshot.clone(),
        version: ExportVersion::Current {
            id: failed.id,
            sequence: failed.sequence,
        },
        format: ExportFormat::default(),
        range: PageRangeSpec::Current(2),
        output_path: output.clone(),
        overwrite: Arc::from([]),
    };
    let engine = ExportEngine::new();
    assert!(matches!(engine.submit(&request), Err(ExportError::Version)));
    assert!(!output.exists());
    request.version = ExportVersion::ConfirmedPrevious {
        requested: failed.id,
        requested_sequence: failed.sequence,
        confirmed: updated.id,
        confirmed_sequence: updated.sequence,
        page_count: 2,
        compiled_at_unix_ms: lease.snapshot.compiled_at_unix_ms,
    };
    let handle = engine.submit(&request)?;
    let recovered = compile(replace(chapter, "Recovered")?, BuildTrigger::Edit)?;
    assert_eq!(recovered.outcome, CompileOutcome::Success);
    assert_eq!(
        recovered
            .last_success
            .as_ref()
            .ok_or("missing recovery snapshot")?
            .pages
            .len(),
        1
    );
    assert!(matches!(
        compiler.jump_from_cursor(cursor),
        Err(ServiceError::Stale)
    ));
    assert_eq!(
        handle.result.recv_timeout(WAIT)?,
        ExportOutcome::Completed {
            files: vec![output.clone()]
        }
    );
    assert!(fs::read(output)?.starts_with(b"%PDF-"));
    assert_eq!(fs::read_to_string(path)?, "Original");
    assert_eq!(lease.world.source(chapter)?.text(), text);
    Ok(())
}
