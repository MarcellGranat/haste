//! The agent's work folder (`~/haste-home` by default) as an Obsidian vault: the agent's
//! instructions, the rules for how to write to people, the people base, templates, the folder for
//! cases, and the personal-data files. Files that are missing are created once from the copies in
//! `vault/`; a file that exists is never touched, it is the user's.

use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// `(path in the vault, content)`.
pub const FILES: [(&str, &str); 12] = [
    ("CLAUDE.md", include_str!("../vault/CLAUDE.md")),
    ("connections.md", include_str!("../vault/connections.md")),
    (
        "people/People.base",
        include_str!("../vault/people/People.base"),
    ),
    (
        "templates/person.md",
        include_str!("../vault/templates/person.md"),
    ),
    (
        "templates/case.md",
        include_str!("../vault/templates/case.md"),
    ),
    ("cases/README.md", include_str!("../vault/cases/README.md")),
    (
        ".obsidian/app.json",
        include_str!("../vault/dot-obsidian/app.json"),
    ),
    (
        ".obsidian/core-plugins.json",
        include_str!("../vault/dot-obsidian/core-plugins.json"),
    ),
    (
        ".obsidian/templates.json",
        include_str!("../vault/dot-obsidian/templates.json"),
    ),
    (".gitignore", include_str!("../vault/dot-gitignore")),
    (
        "secrets-catalog.yaml",
        include_str!("../vault/secrets-catalog.yaml"),
    ),
    (
        "secrets/secrets.yaml",
        include_str!("../vault/secrets/secrets.yaml"),
    ),
];

/// The folder that holds the values; the agent is never allowed in it.
pub const SECRETS_DIR: &str = "secrets";
/// Folders that exist even when empty.
const DIRS: [&str; 4] = ["cases", "people", "templates", "filled"];

/// The folder the filled copies of documents go to; the agent is never allowed in it.
pub const FILLED_DIR: &str = "filled";

/// Makes the folder an Obsidian vault: every missing file and folder is created, none is changed.
/// `secrets/` and the file in it are readable by the user alone.
///
/// # Errors
/// A folder or file cannot be created.
pub fn ensure(workdir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(workdir)?;
    for dir in DIRS {
        std::fs::create_dir_all(workdir.join(dir))?;
    }
    for (rel, text) in FILES {
        let path = workdir.join(rel);
        if path.exists() {
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let private = rel.starts_with(SECRETS_DIR) && rel.contains('/');
        let mut options = std::fs::OpenOptions::new();
        options
            .write(true)
            .create_new(true)
            .mode(if private { 0o600 } else { 0o644 });
        io::Write::write_all(&mut options.open(&path)?, text.as_bytes())?;
    }
    for private in [SECRETS_DIR, FILLED_DIR] {
        std::fs::set_permissions(
            workdir.join(private),
            std::fs::Permissions::from_mode(0o700),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("haste-vault-{name}-{}", std::process::id()))
    }

    #[test]
    fn a_new_folder_becomes_a_vault_and_an_existing_file_is_never_changed() {
        let dir = temp("new");
        ensure(&dir).unwrap();
        for want in [
            ".obsidian/app.json",
            "people/People.base",
            "cases/README.md",
            "connections.md",
            "secrets-catalog.yaml",
            "secrets/secrets.yaml",
            ".gitignore",
        ] {
            assert!(dir.join(want).exists(), "{want}");
        }
        std::fs::write(dir.join("connections.md"), "mine").unwrap();
        ensure(&dir).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("connections.md")).unwrap(),
            "mine"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_secrets_are_private_and_the_catalog_has_no_values() {
        let dir = temp("private");
        ensure(&dir).unwrap();
        let mode = |p: &str| std::fs::metadata(dir.join(p)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode("secrets"), 0o700);
        assert_eq!(mode("filled"), 0o700);
        assert_eq!(mode("secrets/secrets.yaml"), 0o600);
        let catalog = std::fs::read_to_string(dir.join("secrets-catalog.yaml")).unwrap();
        assert!(catalog.contains("id: mother.birth_name_full") && catalog.contains("name_hu:"));
        assert!(!catalog.contains("value:"));
        // the variants of the name, the address, the phone and the bank account are there
        for id in [
            "name.id_card",
            "name.ascii",
            "address.house_number",
            "phone.domestic",
            "bank.main.account_domestic",
        ] {
            assert!(catalog.contains(&format!("id: {id}")), "{id}");
        }
        assert!(std::fs::read_to_string(dir.join(".gitignore"))
            .unwrap()
            .contains('*'));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_instructions_name_cases_people_notes_and_secrets() {
        let text = FILES[0].1;
        for want in [
            "cases/<thread name>/",
            "people/<Name>.md",
            "secrets-catalog.yaml",
        ] {
            assert!(text.contains(want), "{want}");
        }
        assert!(text.contains("attachments"));
    }
}
