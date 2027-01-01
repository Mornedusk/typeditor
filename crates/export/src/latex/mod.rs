mod convert;
mod paths;
mod source;
#[cfg(test)]
mod tests;

use super::{ExportError, ExportPreview, Worker, checkpoint, encode, output};
use crate::{LatexExportRequest, contracts::ExportStage};
use std::{
    borrow::Cow,
    collections::HashSet,
    fs::{self, File},
    io::{BufRead, BufReader, ErrorKind, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
use typeditor_core::bib::{export_slim_bibtex, parse_bibtex};

pub(super) fn inspect(
    request: &LatexExportRequest,
    cancelled: &AtomicBool,
) -> Result<ExportPreview, ExportError> {
    let (_, plan) = catch_unwind(AssertUnwindSafe(|| plan(request, cancelled)))
        .map_err(|_| output::error(&request.main_path, "LaTeX preflight panicked"))??;
    Ok(plan.preview)
}

fn plan(
    request: &LatexExportRequest,
    cancelled: &AtomicBool,
) -> Result<(source::Source, paths::Plan), ExportError> {
    checkpoint(cancelled)?;
    convert::validate(request)?;
    checkpoint(cancelled)?;
    let source = source::analyze(request, cancelled)?;
    checkpoint(cancelled)?;
    let plan = paths::plan(request, &source.bibliographies, &source.images, cancelled)?;
    checkpoint(cancelled)?;
    Ok((source, plan))
}

pub(super) fn write(
    worker: &mut Worker,
    request: &LatexExportRequest,
) -> Result<Vec<PathBuf>, ExportError> {
    let (mut source, plan) = plan(request, &worker.cancelled)?;
    let preview = plan.preview;
    let approved = preview.approved(&request.overwrite, &request.output_path)?;
    let (tex_path, mut dependencies) = preview
        .files
        .split_first()
        .ok_or_else(|| output::error(&request.output_path, "missing planned TeX output"))?;
    let tex_dir = tex_path
        .parent()
        .ok_or_else(|| output::error(tex_path, "missing TeX output directory"))?;
    worker.event.total_files = Some(
        u32::try_from(preview.files.len())
            .map_err(|_| output::error(tex_path, "too many LaTeX output files"))?,
    );
    worker.report(ExportStage::Encoding);
    checkpoint(&worker.cancelled)?;
    let rewritten = source.rewrite(&request.main_source, plan.bib_name.as_deref(), &plan.images);
    drop(plan.images);
    let title = source.title.take();
    let cited_keys = std::mem::take(&mut source.cited_keys);
    drop(source);
    checkpoint(&worker.cancelled)?;
    let tex = convert::convert(request, &rewritten, title.as_deref())?;
    drop(rewritten);
    checkpoint(&worker.cancelled)?;

    let bibliography = if plan.bib_name.is_some() {
        let (bib_path, assets) = dependencies
            .split_first()
            .ok_or_else(|| output::error(tex_path, "missing planned bibliography output"))?;
        dependencies = assets;
        let bib = slim_bibliography(request, &plan.bib_inputs, &cited_keys, &worker.cancelled)?;
        Some((bib_path, bib))
    } else {
        None
    };
    drop(cited_keys);
    drop(plan.bib_inputs);

    checkpoint(&worker.cancelled)?;
    worker.report(ExportStage::Writing);
    if let Some((path, bib)) = bibliography {
        write_file(worker, path, Contents::Bytes(bib.as_bytes()), &approved)?;
    }
    for path in dependencies {
        checkpoint(&worker.cancelled)?;
        let relative = path
            .strip_prefix(tex_dir)
            .map_err(|err| output::error(path, err))?;
        let bytes = request.asset_sources.get(relative);
        let input = paths::check_input(request, relative, bytes.is_some())?;
        let contents = match bytes {
            Some(bytes) => Contents::Bytes(bytes),
            None => Contents::Disk(&input),
        };
        write_file(worker, path, contents, &approved)?;
    }

    // Publish the TeX file only after its bundled dependencies are present.
    write_file(worker, tex_path, Contents::Bytes(tex.as_bytes()), &approved)?;
    worker.report(ExportStage::Finalizing);
    Ok(preview.files)
}

fn slim_bibliography(
    request: &LatexExportRequest,
    inputs: &[PathBuf],
    cited_keys: &HashSet<String>,
    cancelled: &AtomicBool,
) -> Result<String, ExportError> {
    let mut bundled = String::new();
    let mut seen = HashSet::new();
    for relative in inputs {
        checkpoint(cancelled)?;
        let supplied = request.bibliography_sources.get(relative);
        let path = paths::check_input(request, relative, supplied.is_some())?;
        checkpoint(cancelled)?;
        let text = match supplied {
            Some(text) => Cow::Borrowed(text.as_ref()),
            None => Cow::Owned(fs::read_to_string(&path).map_err(|err| output::error(&path, err))?),
        };
        checkpoint(cancelled)?;
        let document = parse_bibtex(&text);
        checkpoint(cancelled)?;
        if let Some(diagnostic) = document.diagnostics.first() {
            return Err(output::error(&path, &diagnostic.message));
        }
        for entry in &document.entries {
            checkpoint(cancelled)?;
            if let Some(key) = cited_keys.get(&entry.key)
                && !seen.insert(key)
            {
                return Err(output::error(
                    &path,
                    format!("duplicate citation key across bibliographies: {key}"),
                ));
            }
        }
        let slim = export_slim_bibtex(
            &text,
            &document,
            cited_keys,
            request.options.strip_private_bib_fields,
        );
        checkpoint(cancelled)?;
        bundled.push_str(&slim);
    }
    Ok(bundled)
}

enum Contents<'a> {
    Bytes(&'a [u8]),
    Disk(&'a Path),
}

fn write_file(
    worker: &mut Worker,
    path: &Path,
    contents: Contents<'_>,
    approved: &HashSet<&Path>,
) -> Result<(), ExportError> {
    checkpoint(&worker.cancelled)?;
    paths::prepare_output(path)?;
    let mut temp = output::create(path)?;
    match contents {
        Contents::Bytes(data) => encode::write_data(data, &mut temp, path, &worker.cancelled)?,
        Contents::Disk(input) => copy_asset(input, &mut temp, path, &worker.cancelled)?,
    }
    checkpoint(&worker.cancelled)?;
    paths::prepare_output(path)?;
    worker.publish(temp, path, approved)
}

fn copy_asset(
    input: &Path,
    writer: &mut impl Write,
    output_path: &Path,
    cancelled: &AtomicBool,
) -> Result<(), ExportError> {
    checkpoint(cancelled)?;
    let file = File::open(input).map_err(|err| output::error(input, err))?;
    let mut reader = BufReader::with_capacity(encode::WRITE_CHUNK, file);
    loop {
        checkpoint(cancelled)?;
        let bytes = match reader.fill_buf() {
            Ok([]) => return Ok(()),
            Ok(bytes) => bytes,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(output::error(input, err)),
        };
        encode::write_data(bytes, writer, output_path, cancelled)?;
        let consumed = bytes.len();
        reader.consume(consumed);
    }
}
