//! The agent's work folder (`~/haste-home` by default) as an Obsidian vault: the agent's
//! instructions, the rules for how to write to people, the people base, templates, the folder for
//! cases, and the personal-data files. Files that are missing are created once from the copies in
//! `vault/`; a file that exists is never touched, it is the user's.

use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// `(path in the vault, content)`.
pub const FILES: [(&str, &str); 11] = [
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
];

/// The values file inside the secrets folder (a template with empty values is made once).
pub const SECRETS_FILE: &str = "secrets.yaml";
const SECRETS_TEMPLATE: &str = include_str!("../vault/secrets/secrets.yaml");
/// Inside the secrets folder: where the filled copies of documents go.
pub const FILLED_DIR: &str = "filled";
/// Folders of the work folder that exist even when empty.
const DIRS: [&str; 3] = ["cases", "people", "templates"];

fn create_new(path: &Path, text: &str, mode: u32) -> io::Result<()> {
    if path.exists() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(mode);
    io::Write::write_all(&mut options.open(path)?, text.as_bytes())
}

/// Makes the work folder an Obsidian vault and the secrets folder ready: every missing file and
/// folder is created, none is changed. The secrets folder holds the personal data and the filled
/// copies of documents. It lives outside the vault (the vault may sync, for example in iCloud)
/// and is readable by the user alone.
///
/// # Errors
/// A folder or file cannot be created.
pub fn ensure(workdir: &Path, secrets_dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(workdir)?;
    for dir in DIRS {
        std::fs::create_dir_all(workdir.join(dir))?;
    }
    for (rel, text) in FILES {
        create_new(&workdir.join(rel), text, 0o644)?;
    }
    std::fs::create_dir_all(secrets_dir.join(FILLED_DIR))?;
    create_new(&secrets_dir.join(SECRETS_FILE), SECRETS_TEMPLATE, 0o600)?;
    for private in [secrets_dir.to_path_buf(), secrets_dir.join(FILLED_DIR)] {
        std::fs::set_permissions(private, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let base = std::env::temp_dir().join(format!("haste-vault-{name}-{}", std::process::id()));
        (base.join("vault"), base.join("secrets"))
    }

    fn clean(dirs: &(std::path::PathBuf, std::path::PathBuf)) {
        let _ = std::fs::remove_dir_all(dirs.0.parent().unwrap());
    }

    #[test]
    fn a_new_folder_becomes_a_vault_and_an_existing_file_is_never_changed() {
        let dirs = temp("new");
        ensure(&dirs.0, &dirs.1).unwrap();
        for want in [
            ".obsidian/app.json",
            "people/People.base",
            "cases/README.md",
            "connections.md",
            "secrets-catalog.yaml",
            ".gitignore",
        ] {
            assert!(dirs.0.join(want).exists(), "{want}");
        }
        std::fs::write(dirs.0.join("connections.md"), "mine").unwrap();
        ensure(&dirs.0, &dirs.1).unwrap();
        assert_eq!(
            std::fs::read_to_string(dirs.0.join("connections.md")).unwrap(),
            "mine"
        );
        clean(&dirs);
    }

    #[test]
    fn the_secrets_live_outside_the_vault_and_are_private() {
        let dirs = temp("private");
        ensure(&dirs.0, &dirs.1).unwrap();
        assert!(
            !dirs.0.join("secrets").exists() && !dirs.0.join("filled").exists(),
            "nothing with values is made in the vault"
        );
        let mode =
            |p: std::path::PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(dirs.1.clone()), 0o700);
        assert_eq!(mode(dirs.1.join("filled")), 0o700);
        assert_eq!(mode(dirs.1.join("secrets.yaml")), 0o600);
        let catalog = std::fs::read_to_string(dirs.0.join("secrets-catalog.yaml")).unwrap();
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
        assert!(std::fs::read_to_string(dirs.0.join(".gitignore"))
            .unwrap()
            .contains('*'));
        clean(&dirs);
    }

    #[test]
    fn the_instructions_name_cases_people_notes_and_secrets() {
        let text = FILES[0].1;
        for want in [
            "cases/<thread name>/",
            "people/<Name>.md",
            "secrets-catalog.yaml",
            "haste-secret fill",
        ] {
            assert!(text.contains(want), "{want}");
        }
        assert!(text.contains("attachments"));
    }
}
