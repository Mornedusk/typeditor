use super::{Cadence, Result};
use crate::contracts::WorkloadProfile;
use clap::{Args, ValueEnum};
use serde::Serialize;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Variant {
    #[default]
    Standard,
    Single,
    Flow,
    Numbered,
    References,
}

#[derive(Args, Clone, Copy, Debug, Serialize)]
pub struct Workload {
    /// Virtual refresh target. Does not affect project bytes or measure presentation.
    #[arg(long, value_enum, default_value = "240")]
    #[serde(skip)]
    pub hz: Cadence,
    #[arg(long, default_value_t = 1428)]
    pub seed: u64,
    #[arg(long, default_value_t = 3000, value_parser = clap::value_parser!(u32).range(1..))]
    pub pages: u32,
    #[arg(long, value_enum, default_value = "mixed")]
    pub profile: WorkloadProfile,
    #[arg(long, value_enum, default_value = "standard")]
    pub variant: Variant,
}

impl Workload {
    pub fn directory(&self) -> PathBuf {
        let name = format!(
            "{:?}-{}-{}-{:?}",
            self.profile, self.seed, self.pages, self.variant
        );
        Path::new("target/bench").join(name.to_ascii_lowercase())
    }

    pub(super) fn workflow(&self) -> bool {
        self.profile == WorkloadProfile::Workflow
    }

    fn chapter_size(&self) -> u32 {
        if self.workflow() { 10 } else { 30 }
    }

    pub(super) fn path_for_page(&self, page: u32) -> String {
        if self.variant == Variant::Single {
            "main.typ".into()
        } else {
            format!("chapters/{:03}.typ", (page - 1) / self.chapter_size() + 1)
        }
    }

    pub(super) fn bibliography(&self) -> u32 {
        if self.workflow() {
            (u64::from(self.pages) * 50_000).div_ceil(3000).min(50_000) as u32
        } else {
            0
        }
    }

    // Iterate in a fixed order, without retaining the whole manuscript in memory.
    pub(super) fn materialize(&self, root: &Path, existing: bool) -> Result<Inputs> {
        if self.pages == 0 {
            return Err("a workload needs at least one page".into());
        }
        if !existing {
            fs::create_dir_all(root)?;
            if fs::read_dir(root)?.next().is_some() {
                return Err(format!(
                    "refusing to write into nonempty directory {}",
                    root.display()
                )
                .into());
            }
            if self.variant != Variant::Single {
                fs::create_dir(root.join("chapters"))?;
            }
        }
        let mut hasher = blake3::Hasher::new();
        let mut file = |name: &str, data: &str| -> Result<()> {
            let path = root.join(name);
            if existing {
                if fs::read(&path)? != data.as_bytes() {
                    return Err(format!(
                        "workload differs from generated input at {}",
                        path.display()
                    )
                    .into());
                }
            } else {
                fs::File::create_new(&path)?.write_all(data.as_bytes())?;
            }
            for bytes in [name.as_bytes(), data.as_bytes()] {
                hasher.update(&(bytes.len() as u64).to_le_bytes());
                hasher.update(bytes);
            }
            Ok(())
        };
        let mut main = String::from(
            "#set page(\"a4\", margin: 14mm)\n#set text(font: \"Libertinus Serif\", size: 10pt)\n",
        );
        if self.variant == Variant::Numbered {
            main.push_str("#set page(numbering: \"1\")\n");
        }
        let mut chapter = String::new();
        let mut chapters = 0;
        for p in 1..=self.pages {
            self.page(&mut chapter, p);
            if p.is_multiple_of(self.chapter_size()) || p == self.pages {
                if self.variant == Variant::Single {
                    main.push_str(&chapter);
                } else {
                    let path = self.path_for_page(p);
                    main.push_str(&format!("#include \"{path}\"\n"));
                    file(&path, &chapter)?;
                    chapters += 1;
                }
                chapter.clear();
            }
        }
        if self.pages >= 10 {
            file("chart.svg", CHART)?;
        }
        if self.workflow() {
            let mut yaml = String::new();
            for key in 1..=self.bibliography() {
                yaml.push_str(&format!("study-{key:05}:\n  type: Book\n  title: Survey of river basin {key}\n  date: {}\n", 1950 + key % 75));
            }
            file("references.yaml", &yaml)?;
            main.push_str("#bibliography(\"references.yaml\", title: none)\n");
        }
        file("main.typ", &main)?;
        Ok(Inputs {
            workload: *self,
            chapter_files: chapters,
            input_blake3: hasher.finalize().to_hex().to_string(),
        })
    }

    fn page(&self, out: &mut String, p: u32) {
        if self.variant != Variant::Flow {
            if p > 1 {
                out.push_str("#pagebreak(weak: true)\n");
            }
            if p.is_multiple_of(30) {
                out.push_str("#set page(flipped: true)\n");
            } else if p > 1 && p % 30 == 1 {
                out.push_str("#set page(flipped: false)\n");
            }
        }
        out.push_str(&format!("= River survey {p} <page-{p}>\n\n"));
        let hash = blake3::hash(&[self.seed.to_le_bytes().as_slice(), &p.to_le_bytes()].concat());
        let start = usize::from(hash.as_bytes()[0]) % PASSAGES.len();
        out.push_str(&format!(
            "Station {p} / reading 0000000000 / sample {}\n\n",
            &hash.to_hex()[..8]
        ));
        for i in 0..PASSAGES.len() {
            if self.workflow() && i > 0 {
                out.push_str(&format!("== Transect {p}.{i} <transect-{p}-{i}>\n\n"));
            }
            out.push_str(PASSAGES[(start + i) % PASSAGES.len()]);
            out.push_str("\n\n");
        }
        if p.is_multiple_of(5) {
            out.push_str(&format!("$ integral_0^1 x^2 dif x = 1/3 $\n\n#table(columns: 3, [Station], [Depth], [Flow], [{p}], [8 m], [32 L/s])\n\n"));
        }
        if p.is_multiple_of(10) {
            out.push_str(
                "#figure(image(\"/chart.svg\", width: 60mm), caption: [Water levels])\n\n",
            );
        }
        if self.variant == Variant::References && p > self.chapter_size() {
            out.push_str(&format!(
                "See #link(<page-{}>)[the preceding chapter].\n\n",
                p - self.chapter_size()
            ));
        }
    }
}

#[derive(Serialize)]
pub(super) struct Inputs {
    #[serde(flatten)]
    pub workload: Workload,
    pub chapter_files: u32,
    pub input_blake3: String,
}

const PASSAGES: [&str; 4] = [
    "清晨的渡口还在薄雾里。测量员沿着石阶走到河边，把水位尺上的刻度抄进纸质记录簿，再用相机拍下水面。 At sunrise the survey team recorded the water level and checked the gauge against a fixed mark on the bridge.",
    "上游有一片浅滩，冬季露出水面的卵石在春汛后重新被覆盖。调查组在两岸各选一个固定点，拉起标绳。 The new channel bends east below the willow grove. Observers take a depth reading every two metres along the line.",
    "午后微风吹过芦苇，河面上细碎的波纹逐渐散开。小船驶回岸边时，记录员核对了采样瓶上的日期和编号。 Each bottle carries the station code and local time. A second observer checks the seal before the samples leave the boat.",
    "回到站里，研究人员把今天的观测值与历年的汛期记录放在一起，标出持续降雨后河床发生变化的位置。 The station keeps the original notebooks in a dry cabinet. Digital copies let researchers compare the river across seasons.",
];

const CHART: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 240 56"><rect width="240" height="56" fill="#e8f4fa"/><path d="M0 45L32 33L65 36L94 16L128 21L164 9L201 25L240 20" fill="none" stroke="#286484" stroke-width="3"/></svg>
"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_controls_input_and_existing_files_are_protected() -> Result<()> {
        let a = tempfile::tempdir()?;
        let b = tempfile::tempdir()?;
        let mut w = Workload {
            hz: Cadence::default(),
            profile: WorkloadProfile::Mixed,
            pages: 31,
            seed: 1428,
            variant: Variant::Standard,
        };
        let first = w.materialize(a.path(), false)?;
        assert_eq!(first.chapter_files, 2);
        assert_eq!(
            first.input_blake3,
            w.materialize(b.path(), false)?.input_blake3
        );
        w.seed += 1;
        assert!(w.materialize(a.path(), true).is_err());
        assert!(w.materialize(a.path(), false).is_err());
        assert_ne!(
            first.input_blake3,
            w.materialize(tempfile::tempdir()?.path(), false)?
                .input_blake3
        );
        assert!((550..700).contains(&PASSAGES.concat().chars().count()));
        Ok(())
    }
}
