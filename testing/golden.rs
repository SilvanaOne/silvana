//! Compares values with a file in `tests/golden` that an earlier version of the code wrote.
//! `SILVANA_GOLDEN=write cargo test` writes the file and lets the test fail, so it never passes by accident.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Default)]
pub struct Golden {
    values: BTreeMap<String, String>,
}

#[allow(dead_code)]
impl Golden {
    pub fn text(&mut self, name: impl Into<String>, value: impl std::fmt::Display) -> TestResult {
        let (name, value) = (name.into(), value.to_string());
        if name.contains(" = ") || name.contains('\n') || value.contains('\n') {
            return Err(format!("{name}: names and values must fit on one line").into());
        }
        if self.values.insert(name.clone(), value).is_some() {
            return Err(format!("{name} was added twice").into());
        }
        Ok(())
    }

    pub fn bytes(&mut self, name: impl Into<String>, value: &[u8]) -> TestResult {
        let mut hex = String::with_capacity(value.len() * 2);
        for byte in value {
            write!(hex, "{byte:02x}")?;
        }
        self.text(name, hex)
    }

    pub fn check(self, file: &str) -> TestResult {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/golden")
            .join(file);
        if std::env::var("SILVANA_GOLDEN").is_ok_and(|mode| mode == "write") {
            let mut text = String::new();
            for (name, value) in &self.values {
                writeln!(text, "{name} = {value}")?;
            }
            if let Some(folder) = path.parent() {
                std::fs::create_dir_all(folder)?;
            }
            std::fs::write(&path, text)?;
            return Err(format!(
                "wrote {}, run the test again without SILVANA_GOLDEN",
                path.display()
            )
            .into());
        }

        let stored =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut stored_values = BTreeMap::new();
        for line in stored.lines() {
            let (name, value) = line
                .split_once(" = ")
                .or_else(|| line.strip_suffix(" =").map(|name| (name, "")))
                .ok_or_else(|| format!("{}: cannot read the line {line:?}", path.display()))?;
            stored_values.insert(name.to_string(), value.to_string());
        }

        let mut report = String::new();
        for (name, value) in &self.values {
            match stored_values.remove(name) {
                Some(old) if old == *value => {}
                Some(old) => write!(report, "\n{name}\n  stored: {old}\n  now:    {value}")?,
                None => write!(report, "\n{name}\n  not in the file\n  now:    {value}")?,
            }
        }
        for name in stored_values.keys() {
            write!(report, "\n{name}\n  only in the file")?;
        }
        if report.is_empty() {
            Ok(())
        } else {
            Err(format!("{} does not match:{report}", path.display()).into())
        }
    }
}
