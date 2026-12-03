//! Rules for namespace and repository names.

/// Words that occupy the top level of the web UI's paths, so no user or organisation may be
/// named after them.
const RESERVED: &[&str] = &[
    ".well-known", "about", "admin", "api", "assets", "device", "download", "downloads", "explore", "favicon.ico",
    "health", "help", "licenses", "login", "logout", "new", "oauth", "org", "orgs", "raw", "robots.txt",
    "settings", "setup", "signup", "static", "user", "users",
];

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("names must be 1 to 39 characters")]
    Length,
    #[error("names may contain only lowercase letters, digits and single hyphens, and may not start or end with a hyphen")]
    Characters,
    #[error("'{0}' is reserved")]
    Reserved(String),
    #[error("repository names have the form owner/name")]
    NotOwnerSlashName,
    #[error("repository names may contain only letters, digits, '-', '_' and '.', and may not start with '.'")]
    RepositoryCharacters,
    #[error("branch names are '/'-separated parts of letters, digits, '-', '_' and '.', none empty or starting with '.', at most 100 characters in all")]
    BranchCharacters,
}

/// Checks a username or organisation name. They share one table and the top level of the
/// URL space, so the rule is the same for both: lowercase ASCII letters and digits with
/// single interior hyphens, as on GitHub.
pub fn check_namespace(name: &str) -> Result<(), NameError> {
    if name.is_empty() || name.len() > 39 {
        return Err(NameError::Length);
    }
    let valid_chars = name
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    if !valid_chars || name.starts_with('-') || name.ends_with('-') || name.contains("--") {
        return Err(NameError::Characters);
    }
    if RESERVED.contains(&name) {
        return Err(NameError::Reserved(name.to_owned()));
    }
    Ok(())
}

/// Checks one segment of a Lore repository name: ASCII alphanumerics, `-`, `_` and `.`,
/// not empty and not starting with `.`. This is Lore's own rule.
fn check_repository_segment(segment: &str) -> Result<(), NameError> {
    let valid = !segment.is_empty()
        && segment.len() <= 100
        && !segment.starts_with('.')
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
    if valid { Ok(()) } else { Err(NameError::RepositoryCharacters) }
}

/// Checks a branch name lore-forge gives Lore, such as a new repository's default branch.
/// Lore itself takes any name that is not a 32-digit ID; this is stricter, so the name is
/// safe in paths and on every platform: `/`-separated segments under the rule for
/// repository names, 100 characters at most.
pub fn check_branch_name(name: &str) -> Result<(), NameError> {
    let valid = name.len() <= 100 && name.split('/').all(|segment| check_repository_segment(segment).is_ok());
    if valid { Ok(()) } else { Err(NameError::BranchCharacters) }
}

/// Splits a Lore repository name into its owner and repository parts, checking both.
pub fn split_repository_name(full: &str) -> Result<(&str, &str), NameError> {
    let mut parts = full.split('/');
    let (Some(owner), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(NameError::NotOwnerSlashName);
    };
    check_namespace(owner)?;
    check_repository_segment(name)?;
    Ok((owner, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespace_names() {
        assert!(check_namespace("studio").is_ok());
        assert!(check_namespace("a-b-1").is_ok());
        assert_eq!(check_namespace(""), Err(NameError::Length));
        assert_eq!(check_namespace("Studio"), Err(NameError::Characters));
        assert_eq!(check_namespace("-a"), Err(NameError::Characters));
        assert_eq!(check_namespace("a--b"), Err(NameError::Characters));
        assert!(matches!(check_namespace("settings"), Err(NameError::Reserved(_))));
    }

    #[test]
    fn repository_names() {
        assert_eq!(split_repository_name("studio/game"), Ok(("studio", "game")));
        assert_eq!(split_repository_name("studio/Game_v2.x"), Ok(("studio", "Game_v2.x")));
        assert_eq!(split_repository_name("game"), Err(NameError::NotOwnerSlashName));
        assert_eq!(split_repository_name("a/b/c"), Err(NameError::NotOwnerSlashName));
        assert_eq!(split_repository_name("studio/.git"), Err(NameError::RepositoryCharacters));
        assert_eq!(split_repository_name("studio/"), Err(NameError::RepositoryCharacters));
    }

    #[test]
    fn branch_names() {
        assert!(check_branch_name("main").is_ok());
        assert!(check_branch_name("release/1.0").is_ok());
        assert_eq!(check_branch_name(""), Err(NameError::BranchCharacters));
        assert_eq!(check_branch_name("a//b"), Err(NameError::BranchCharacters));
        assert_eq!(check_branch_name("/main"), Err(NameError::BranchCharacters));
        assert_eq!(check_branch_name(".hidden"), Err(NameError::BranchCharacters));
        assert_eq!(check_branch_name("a b"), Err(NameError::BranchCharacters));
        assert_eq!(check_branch_name(&"a".repeat(101)), Err(NameError::BranchCharacters));
    }
}
