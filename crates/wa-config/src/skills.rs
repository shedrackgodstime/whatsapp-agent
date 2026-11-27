//! Trusted local instruction adapter.
//!
//! This is the only place that reads operator instruction files. It never reads
//! group messages. `AGENTS.md` becomes a global skill; each `skills/*/SKILL.md`
//! becomes one named skill. Files are re-read on every turn, so SSH edits take
//! effect without a config schema change or a second watcher.

use std::fs;
use std::path::{Path, PathBuf};

use wa_domain::PortResult;
use wa_domain::error::PortError;
use wa_domain::model::{Skill, SkillId};
use wa_domain::ports::SkillSource;

const MAX_FILE_CHARS: usize = 8_000;

#[derive(Debug, Clone)]
pub struct FileSkillSource {
    root: PathBuf,
}

impl FileSkillSource {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

impl SkillSource for FileSkillSource {
    fn load(&self) -> PortResult<Vec<Skill>> {
        let mut skills = Vec::new();

        let agents = self.root.join("AGENTS.md");
        if agents.is_file() {
            skills.push(Skill {
                id: SkillId::try_new("global-instructions")
                    .map_err(|err| PortError::Invalid(err.to_string()))?,
                name: "Global instructions".to_owned(),
                description: "Operator-authored rules for every chat".to_owned(),
                body: read_capped(&agents)?,
            });
        }

        let skills_dir = self.root.join("skills");
        if skills_dir.is_dir() {
            let mut dirs: Vec<PathBuf> = fs::read_dir(&skills_dir)
                .map_err(|err| {
                    PortError::Unavailable(format!("cannot read {}: {err}", skills_dir.display()))
                })?
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|path| path.is_dir())
                .collect();
            dirs.sort();

            for dir in dirs {
                let file = dir.join("SKILL.md");
                if !file.is_file() {
                    continue;
                }
                if let Some(skill) = parse_skill(&read_capped(&file)?)? {
                    skills.push(skill);
                }
            }
        }

        Ok(skills)
    }
}

fn read_capped(path: &Path) -> PortResult<String> {
    let raw = fs::read_to_string(path)
        .map_err(|err| PortError::Unavailable(format!("cannot read {}: {err}", path.display())))?;
    let chars = raw.chars().count();
    if chars > MAX_FILE_CHARS {
        return Err(PortError::Invalid(format!(
            "instruction file {} exceeds {MAX_FILE_CHARS} characters",
            path.display()
        )));
    }
    Ok(raw.trim().to_owned())
}

fn parse_skill(raw: &str) -> PortResult<Option<Skill>> {
    let mut lines = raw.lines().map(|line| line.trim_end_matches('\r'));
    if lines.next().is_none_or(|line| line.trim() != "---") {
        return Err(PortError::Invalid("SKILL.md has no frontmatter".to_owned()));
    }

    let mut id = None;
    let mut name = None;
    let mut description = None;
    let mut closed = false;
    for line in lines.by_ref() {
        if line.trim() == "---" {
            closed = true;
            break;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim().trim_matches('"').to_owned();
        match key.trim() {
            "id" => id = Some(value),
            "name" => name = Some(value),
            "description" => description = Some(value),
            _ => {}
        }
    }
    if !closed {
        return Err(PortError::Invalid(
            "SKILL.md frontmatter is not closed".to_owned(),
        ));
    }

    let body = lines.collect::<Vec<_>>().join("\n").trim().to_owned();
    if body.is_empty() {
        return Err(PortError::Invalid("SKILL.md has an empty body".to_owned()));
    }

    let raw_id = id.ok_or_else(|| PortError::Invalid("SKILL.md has no id".to_owned()))?;
    Ok(Some(Skill {
        id: SkillId::try_new(raw_id).map_err(|err| PortError::Invalid(err.to_string()))?,
        name: name.unwrap_or_default(),
        description: description.unwrap_or_default(),
        body,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter_and_body() {
        let raw =
            "---\r\nid: demo\r\nname: Demo\r\ndescription: A test\r\n---\r\n\r\nDo one thing.\r\n";
        let skill = parse_skill(raw).expect("parse").expect("skill");
        assert_eq!(skill.id.as_str(), "demo");
        assert_eq!(skill.name, "Demo");
        assert_eq!(skill.description, "A test");
        assert_eq!(skill.body, "Do one thing.");
    }

    #[test]
    fn malformed_frontmatter_fails_closed() {
        assert!(parse_skill("# no frontmatter").is_err());
        assert!(parse_skill("---\nid: demo\nno closing marker").is_err());
        assert!(parse_skill("---\nid: demo\n---\n").is_err());
    }

    #[test]
    fn oversized_file_is_rejected() {
        let root = std::env::temp_dir().join(format!("wa-skill-cap-{}", std::process::id()));
        fs::create_dir_all(&root).expect("temp dir");
        let path = root.join("AGENTS.md");
        fs::write(&path, "x".repeat(MAX_FILE_CHARS + 1)).expect("write");
        assert!(read_capped(&path).is_err());
        let _ = fs::remove_dir_all(root);
    }
}
