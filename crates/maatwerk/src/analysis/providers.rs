//! `providers.toml` (DESIGN §6.2): the worker command of each job, as an argv (no shell).
//!
//! The built-in commands run the workers of `{data}/venv`. An optional `providers.toml` in the config folder
//! (`~/.config/maatwerk/`) replaces the command of a job; it is the seam for tests and development (fake workers):
//!
//! ```toml
//! [beats]
//! command = ["{python}", "/pad/naar/mijn_tellers.py"]
//! [separate]
//! command = ["{python}", "-I", "-m", "maatwerk_workers.separate_demucs"]
//! ```
//!
//! Params come from the settings only (the separation model). Problems in the file are reported and the default
//! kept. Placeholders: `{python}` = the analysis venv's interpreter (`{data}/venv/bin/python`,
//! `{data}\venv\Scripts\python.exe` on Windows), `{data}` = the data folder.

use std::path::Path;

use toml_edit::{DocumentMut, Item};

/// File name in the config folder.
pub const PROVIDERS_FILE: &str = "providers.toml";

/// One job's worker.
#[derive(Debug, Clone, PartialEq)]
pub struct Provider {
    /// Its name (`beat_this`, `demucs`): goes into the manifest's job entries.
    pub name: &'static str,
    /// argv with placeholders.
    pub command: Vec<String>,
}

impl Provider {
    fn module(name: &'static str, module: &str) -> Provider {
        Provider {
            name,
            command: ["{python}", "-I", "-m", module].map(str::to_owned).to_vec(),
        }
    }

    /// The command with `{python}` and `{data}` filled in.
    pub fn argv(&self, python: &Path, data: &Path) -> Vec<String> {
        self.command
            .iter()
            .map(|a| {
                a.replace("{python}", &python.display().to_string())
                    .replace("{data}", &data.display().to_string())
            })
            .collect()
    }
}

/// The workers of the jobs this version runs.
#[derive(Debug, Clone, PartialEq)]
pub struct Providers {
    pub beats: Provider,
    pub separator: Provider,
}

impl Default for Providers {
    fn default() -> Self {
        Providers {
            beats: Provider::module("beat_this", "maatwerk_workers.beats_beatthis"),
            separator: Provider::module("demucs", "maatwerk_workers.separate_demucs"),
        }
    }
}

impl Providers {
    /// The defaults, with the commands of `providers.toml` in `config_dir` if it exists; with the problems found.
    pub fn load(config_dir: Option<&Path>) -> (Providers, Vec<String>) {
        let Some(path) = config_dir.map(|d| d.join(PROVIDERS_FILE)) else {
            return (Providers::default(), Vec::new());
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => Providers::parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Providers::default(), Vec::new()),
            Err(e) => (
                Providers::default(),
                vec![format!("{PROVIDERS_FILE} kon niet gelezen worden ({e})")],
            ),
        }
    }

    /// The defaults with the commands `text` gives; entries that do not make sense keep the default and come
    /// back as issues.
    pub fn parse(text: &str) -> (Providers, Vec<String>) {
        let mut p = Providers::default();
        let doc: DocumentMut = match text.parse() {
            Ok(d) => d,
            Err(e) => {
                let e: toml_edit::TomlError = e;
                let first = e.to_string().lines().next().unwrap_or_default().to_owned();
                return (
                    p,
                    vec![format!("{PROVIDERS_FILE} is geen geldige TOML ({first})")],
                );
            }
        };
        let mut issues = Vec::new();
        for (key, item) in doc.iter() {
            let target = match key {
                "beats" => &mut p.beats,
                "separate" => &mut p.separator,
                _ => {
                    issues.push(format!(
                        "{PROVIDERS_FILE}: [{key}] onbekend (enkel [beats] en [separate], met command = [\u{2026}])"
                    ));
                    continue;
                }
            };
            let Some(t) = item.as_table_like() else {
                issues.push(format!("{PROVIDERS_FILE}: {key} moet een tabel zijn"));
                continue;
            };
            for (k, _) in t.iter().filter(|(k, _)| *k != "command") {
                issues.push(format!("{PROVIDERS_FILE}: [{key}] {k} onbekend (enkel command)"));
            }
            match t.get("command").map(strings) {
                Some(Some(c)) if !c.is_empty() => target.command = c,
                Some(_) => issues.push(format!(
                    "{PROVIDERS_FILE}: [{key}] command moet een lijst teksten zijn"
                )),
                None => issues.push(format!("{PROVIDERS_FILE}: [{key}] heeft geen command")),
            }
        }
        (p, issues)
    }
}

fn strings(item: &Item) -> Option<Vec<String>> {
    item.as_array()?
        .iter()
        .map(|v| v.as_str().map(str::to_owned))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let p = Providers::default();
        assert_eq!((p.beats.name, p.separator.name), ("beat_this", "demucs"));
        assert_eq!(
            p.beats.argv(Path::new("/d/venv/bin/python"), Path::new("/d")),
            [
                "/d/venv/bin/python",
                "-I",
                "-m",
                "maatwerk_workers.beats_beatthis"
            ]
        );
        assert_eq!(Providers::load(None), (p.clone(), vec![]));
        let d = crate::ui::test_support::temp_dir("providers");
        assert_eq!(Providers::load(Some(d.path())), (p, vec![]), "no file = defaults");
    }

    #[test]
    fn a_user_file_replaces_commands() {
        let text = r#"
            # nepwerkers
            [beats]
            command = ["{data}/mijn-tellers", "--snel"]
        "#;
        let (p, issues) = Providers::parse(text);
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(p.separator, Providers::default().separator);
        assert_eq!(p.beats.name, "beat_this");
        assert_eq!(
            p.beats.argv(Path::new("/py"), Path::new("/data")),
            ["/data/mijn-tellers", "--snel"]
        );
    }

    #[test]
    fn bad_entries_keep_the_defaults() {
        let text = r#"
            [separator.demucs]
            command = ["x"]
            [beats]
            command = "geen lijst"
            params = { model = "x" }
            [separate]
        "#;
        let (p, issues) = Providers::parse(text);
        assert_eq!(p, Providers::default());
        assert_eq!(
            issues,
            [
                "providers.toml: [separator] onbekend (enkel [beats] en [separate], met command = […])",
                "providers.toml: [beats] params onbekend (enkel command)",
                "providers.toml: [beats] command moet een lijst teksten zijn",
                "providers.toml: [separate] heeft geen command",
            ]
        );
        let (p, issues) = Providers::parse("[[[");
        assert_eq!(p, Providers::default());
        assert!(
            issues[0].starts_with("providers.toml is geen geldige TOML"),
            "{issues:?}"
        );
        let d = crate::ui::test_support::temp_dir("providers");
        std::fs::write(d.path().join(PROVIDERS_FILE), "x = = 1").unwrap();
        let (p, issues) = Providers::load(Some(d.path()));
        assert_eq!(p, Providers::default());
        assert_eq!(issues.len(), 1);
    }
}
