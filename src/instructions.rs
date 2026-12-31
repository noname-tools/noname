//! The instruction files each engine other than Claude reads, and the skills it has, for
//! `/memory`, `/skills` and `/status`.

use std::path::{Path, PathBuf};

/// The folders the files are looked for in.
pub(crate) struct Places {
    pub(crate) cwd: PathBuf,
    pub(crate) home: PathBuf,
    /// `XDG_CONFIG_HOME`.
    pub(crate) config: PathBuf,
    /// `CODEX_HOME`.
    pub(crate) codex: PathBuf,
}

/// An instruction file an engine reads, or would read once it is there.
#[derive(Debug, PartialEq)]
pub(crate) struct Doc {
    pub(crate) path: PathBuf,
    pub(crate) who: &'static str,
}

fn doc(path: PathBuf, who: &'static str) -> Doc {
    Doc { path, who }
}

const HERE: &str = "this project";
const ABOVE: &str = "from a folder above";
const ALL: &str = "all projects";

impl Places {
    pub(crate) fn here() -> Places {
        let home = PathBuf::from(crate::sys::home());
        let codex =
            crate::sys::envdir("CODEX_HOME").map_or_else(|| home.join(".codex"), PathBuf::from);
        Places {
            cwd: std::env::current_dir().unwrap_or_default(),
            config: PathBuf::from(crate::sys::xdg("XDG_CONFIG_HOME", ".config")),
            home,
            codex,
        }
    }

    /// The folders from the working folder up to the root of its repository; the working folder
    /// alone outside one.
    fn project(&self) -> Vec<&Path> {
        let root = self.cwd.ancestors().position(|d| d.join(".git").exists());
        self.cwd
            .ancestors()
            .take(root.map_or(1, |n| n + 1))
            .collect()
    }
}

/// The first of `names` that is a file in `d`.
fn first(d: &Path, names: &[&str]) -> Option<PathBuf> {
    names.iter().map(|n| d.join(n)).find(|f| f.is_file())
}

/// One file per folder of `dirs`, the first of `names` that is there, and `names[make]` for the
/// working folder when it has none.
fn project_docs<'a>(dirs: impl Iterator<Item = &'a Path>, names: &[&str], make: usize) -> Vec<Doc> {
    let mut v = vec![];
    for (i, d) in dirs.enumerate() {
        match first(d, names) {
            Some(f) => v.push(doc(f, if i == 0 { HERE } else { ABOVE })),
            None if i == 0 => v.push(doc(d.join(names[make]), HERE)),
            None => {}
        }
    }
    v
}

/// The file in the user's own folder: the first of `files` that is there, else the first of them,
/// to be made.
fn global(files: &[PathBuf]) -> Doc {
    let f = files.iter().find(|f| f.is_file()).unwrap_or(&files[0]);
    doc(f.clone(), ALL)
}

/// The instruction files the engine with id `engine` reads, `None` when noname does not know
/// them.
pub(crate) fn docs(engine: &str, at: &Places) -> Option<Vec<Doc>> {
    let all = || at.cwd.ancestors();
    Some(match engine {
        // only one file, from the working folder alone
        "native" => project_docs(std::iter::once(at.cwd.as_path()), &NATIVE, 0),
        "codex" => {
            let mut v = vec![global(&[
                at.codex.join("AGENTS.md"),
                at.codex.join("AGENTS.override.md"),
            ])];
            let over = at.codex.join("AGENTS.override.md");
            if over.is_file() {
                v[0] = doc(over, ALL);
            }
            let dirs = at.project();
            v.extend(project_docs(
                dirs.into_iter(),
                &["AGENTS.override.md", "AGENTS.md"],
                1,
            ));
            v
        }
        "opencode" | "acp:opencode" => {
            let mut v = vec![global(&[
                at.config.join("opencode/AGENTS.md"),
                at.home.join(".claude/CLAUDE.md"),
            ])];
            v.extend(project_docs(all(), &NATIVE, 0));
            v
        }
        "acp:gemini" => {
            let mut v = vec![global(&[at.home.join(".gemini/GEMINI.md")])];
            v.extend(project_docs(all(), &["GEMINI.md"], 0));
            v
        }
        "acp:qwen" => {
            let mut v = vec![global(&[at.home.join(".qwen/QWEN.md")])];
            v.extend(project_docs(all(), &["QWEN.md"], 0));
            v
        }
        _ => return None,
    })
}

const NATIVE: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];

/// Skills as (name, description, path of `SKILL.md`).
type Skills = Vec<(String, String, PathBuf)>;

/// The skills the engine with id `engine` finds in its own folders.
pub(crate) fn engine_skills(engine: &str, at: &Places) -> Skills {
    let (mut folders, project): (Vec<PathBuf>, &[&str]) = match engine {
        "codex" => (
            vec![
                at.home.join(".agents/skills"),
                at.codex.join("skills"),
                PathBuf::from("/etc/codex/skills"),
            ],
            &[".agents/skills", ".codex/skills"],
        ),
        "opencode" | "acp:opencode" => (
            vec![
                at.config.join("opencode/skills"),
                at.config.join("opencode/skill"),
                at.home.join(".claude/skills"),
                at.home.join(".agents/skills"),
            ],
            &[
                ".opencode/skills",
                ".opencode/skill",
                ".claude/skills",
                ".agents/skills",
            ],
        ),
        _ => return vec![],
    };
    let mut all: Vec<PathBuf> = at
        .project()
        .into_iter()
        .flat_map(|d| project.iter().map(|p| d.join(p)))
        .collect();
    all.append(&mut folders);
    let mut v = vec![];
    for f in &all {
        crate::engine::skills_in(f, &mut v);
    }
    // the nearest folder wins, as it was read first
    let mut seen = std::collections::HashSet::new();
    v.retain(|s| seen.insert(s.0.clone()));
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;

    fn places(d: &Scratch, cwd: &str) -> Places {
        Places {
            cwd: d.join(cwd),
            home: d.join("home"),
            config: d.join("home/.config"),
            codex: d.join("home/.codex"),
        }
    }

    fn write(d: &Scratch, f: &str, t: &str) {
        let f = d.join(f);
        std::fs::create_dir_all(f.parent().expect("a parent")).expect("folders");
        std::fs::write(f, t).expect("a file");
    }

    fn paths(d: &Scratch, engine: &str, cwd: &str) -> Vec<String> {
        docs(engine, &places(d, cwd))
            .expect("a known engine")
            .iter()
            .filter(|x| x.path.starts_with(d.path()))
            .map(|x| {
                let p = x.path.strip_prefix(d.path()).expect("inside");
                p.to_string_lossy().replace('\\', "/")
            })
            .collect()
    }

    #[test]
    fn the_own_agent_reads_one_file_of_the_working_folder() {
        let d = Scratch::new("docs-native");
        write(&d, "p/x", "");
        assert_eq!(paths(&d, "native", "p"), ["p/AGENTS.md"]);
        write(&d, "p/CLAUDE.md", "c");
        assert_eq!(paths(&d, "native", "p"), ["p/CLAUDE.md"]);
        write(&d, "p/AGENTS.md", "a");
        assert_eq!(paths(&d, "native", "p"), ["p/AGENTS.md"]);
    }

    #[test]
    fn codex_reads_its_own_folder_and_the_repository() {
        let d = Scratch::new("docs-codex");
        write(&d, "r/.git/HEAD", "");
        write(&d, "r/AGENTS.md", "root");
        write(&d, "r/sub/AGENTS.md", "sub");
        write(&d, "r/sub/AGENTS.override.md", "mine");
        write(&d, "AGENTS.md", "outside the repository");
        assert_eq!(
            paths(&d, "codex", "r/sub"),
            [
                "home/.codex/AGENTS.md",
                "r/sub/AGENTS.override.md",
                "r/AGENTS.md"
            ]
        );
        write(&d, "home/.codex/AGENTS.override.md", "o");
        assert_eq!(paths(&d, "codex", "r")[0], "home/.codex/AGENTS.override.md");
    }

    #[test]
    fn opencode_takes_claude_files_where_it_has_no_own() {
        let d = Scratch::new("docs-opencode");
        write(&d, "home/.claude/CLAUDE.md", "g");
        write(&d, "p/CLAUDE.md", "c");
        let v = paths(&d, "opencode", "p");
        assert_eq!(v[..2], ["home/.claude/CLAUDE.md", "p/CLAUDE.md"]);
        write(&d, "home/.config/opencode/AGENTS.md", "g");
        assert_eq!(
            paths(&d, "acp:opencode", "p")[0],
            "home/.config/opencode/AGENTS.md"
        );
    }

    #[test]
    fn an_agent_noname_does_not_know_has_no_list() {
        let d = Scratch::new("docs-unknown");
        assert_eq!(docs("acp:goose", &places(&d, "p")), None);
        assert_eq!(docs("agy", &places(&d, "p")), None);
        assert!(docs("acp:gemini", &places(&d, "p")).is_some());
    }

    #[test]
    fn skills_come_from_the_engines_folders_and_the_nearest_wins() {
        let d = Scratch::new("docs-skills");
        let skill =
            |name: &str, about: &str| format!("---\nname: {name}\ndescription: {about}\n---\n");
        write(&d, "home/.codex/skills/a/SKILL.md", &skill("a", "home"));
        write(&d, "home/.agents/skills/b/SKILL.md", &skill("b", "agents"));
        write(&d, "p/.agents/skills/a/SKILL.md", &skill("a", "project"));
        let v = engine_skills("codex", &places(&d, "p"));
        let got: Vec<(&str, &str)> = v
            .iter()
            .filter(|s| s.2.starts_with(d.path()))
            .map(|s| (s.0.as_str(), s.1.as_str()))
            .collect();
        assert_eq!(got, [("a", "project"), ("b", "agents")]);
        assert!(engine_skills("native", &places(&d, "p")).is_empty());
    }
}
