//! Files that hold secrets, of which nothing is copied.

/// Endings of files that only show what a real one looks like.
const EXAMPLES: [&str; 5] = [".example", ".sample", ".template", ".dist", ".defaults"];
const NAMES: [&str; 16] = [
    ".envrc",
    ".git-credentials",
    ".htpasswd",
    ".netrc",
    ".npmrc",
    ".pgpass",
    ".pypirc",
    "_netrc",
    "credentials",
    "credentials.json",
    "id_dsa",
    "id_ecdsa",
    "id_ed25519",
    "id_rsa",
    "secrets.json",
    "secrets.toml",
];
const ENDINGS: [&str; 13] = [
    ".env",
    ".jks",
    ".kdbx",
    ".key",
    ".keystore",
    ".p12",
    ".pem",
    ".pfx",
    ".ppk",
    ".tfvars",
    "secrets.yaml",
    "secrets.yml",
    ".tfvars.json",
];

/// Whether a file of this name is there to hold secrets, such as `.env.local`.
pub fn is_secret(name: &str) -> bool {
    let name = name.to_lowercase();
    if EXAMPLES.iter().any(|ending| name.ends_with(ending)) {
        return false;
    }
    name.starts_with(".env.")
        || NAMES.contains(&name.as_str())
        || ENDINGS.iter().any(|ending| name.ends_with(ending))
}

#[cfg(test)]
mod tests {
    use super::is_secret;

    #[test]
    fn secrets_are_told_by_the_name() {
        for name in [
            ".env",
            ".env.local",
            ".ENV",
            "prod.env",
            ".envrc",
            "id_rsa",
            "server.pem",
            "secrets.yml",
        ] {
            assert!(is_secret(name), "{name}");
        }
        for name in [
            "env.rs",
            ".env.example",
            "environment.md",
            "id_rsa.pub",
            "secrets.rs",
            "keys.py",
        ] {
            assert!(!is_secret(name), "{name}");
        }
    }
}
