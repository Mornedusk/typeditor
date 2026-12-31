//! Background-only compilation of one viewport equation at a time.
mod cache;
mod prelude;
#[cfg(test)]
mod tests;
mod world;

use super::vector::{self, VectorMathDisplayList};
use std::{ops::Range, sync::Arc};
use typeditor_core::contracts::{BuildId, PagedDocument, WorldProvider};
use typst_syntax::Source;
use world::MicroWorld;

const LEFT: &str = r##"#box(width: 1pt, height: 1pt, baseline: bottom, fill: rgb("#010203"))[]"##;
const RIGHT: &str = r##"#box(width: 1pt, height: 1pt, baseline: bottom, fill: rgb("#030201"))[]"##;
pub(super) const MAX_FORMULA: usize = 8192;
const MAINTENANCE_INTERVAL: u8 = 32;

#[derive(Default)]
pub(super) struct Compiler {
    index: prelude::Index,
    verification: world::Verification,
    cache: cache::Cache,
    fresh_compiles: u8,
}

pub(super) struct FormulaRequest<'a> {
    pub source: &'a Source,
    pub range: Range<usize>,
    pub display: bool,
    pub provider: Option<&'a dyn WorldProvider>,
    pub build: BuildId,
    pub size: f32,
    pub fg: u32,
    pub scale: f32,
}

impl Compiler {
    pub(super) fn compile(
        &mut self,
        request: FormulaRequest<'_>,
    ) -> Option<Arc<VectorMathDisplayList>> {
        let result = self.compile_formula(request);
        // Include failed attempts and wildcard retries, but never request
        // maintenance between Typst layout and native rasterization.
        if self.fresh_compiles >= MAINTENANCE_INTERVAL {
            self.fresh_compiles -= MAINTENANCE_INTERVAL;
            typeditor_core::compiler::request_comemo_evict(2);
        }
        result
    }

    fn compile_formula(
        &mut self,
        request: FormulaRequest<'_>,
    ) -> Option<Arc<VectorMathDisplayList>> {
        let FormulaRequest {
            source,
            range,
            display,
            provider,
            build,
            size,
            fg,
            scale,
        } = request;
        if range.is_empty()
            || range.len() > MAX_FORMULA
            || !size.is_finite()
            || !(1.0..=512.0).contains(&size)
            || !scale.is_finite()
            || scale <= 0.0
        {
            return None;
        }
        let formula = source.text().get(range.clone())?;
        let prelude = self.index.resolve(source, &range, display)?;
        let size_q = (size * 64.0).round() as u32;
        let fg = fg & 0xffffff;
        let mut text = format!(
            "#set page(width: auto, height: auto, margin: 0pt)\n#set text(fill: rgb(\"#{fg:06x}\"), size: {}pt)\n",
            f64::from(size_q) * 0.75 / 64.0
        );
        if display {
            text.push_str("#set math.equation(numbering: none)\n");
        }
        let style = text;
        // Wildcards are opaque until evaluation. Only retry a failed compile,
        // never a failed read verification or vector conversion.
        for bare in [false, true] {
            let mut text = style.clone();
            let depth = if bare {
                0
            } else {
                prelude.write(source.text(), &mut text)?
            };
            let env = self.verification.freeze(provider, build, source)?;
            let identity = env.identity(source.id());
            let key = cache::key(identity, &text, formula, size_q, fg, display, scale);
            if let Some(list) = self.cache.get(key, &env) {
                return Some(list);
            }

            if !display {
                text.push_str(LEFT);
            }
            // Only this segment can yield precise hits. A glyph from a copied
            // declaration or imported file is resolved by the vector fallback.
            let synthetic = text.len()..text.len() + formula.len();
            text.push_str(formula);
            if !display {
                text.push_str(RIGHT);
            }
            text.extend(std::iter::repeat_n(']', depth));

            let world = MicroWorld::new(Source::new(source.id(), text), &env);
            let output = typst::compile::<PagedDocument>(&world).output;
            self.fresh_compiles += 1;
            let doc = match output {
                Ok(doc) => doc,
                Err(_) if !bare && prelude.wildcard => continue,
                Err(_) => return None,
            };
            let list = vector::convert(&doc, &world, synthetic, display, scale, fg)?;
            let reads = world.dependencies()?;
            let latest = self.verification.freeze(provider, build, source)?;
            if identity != latest.identity(source.id()) || !reads.valid(&latest) {
                return None;
            }
            return Some(self.cache.insert(key, reads, list));
        }
        None
    }
}
