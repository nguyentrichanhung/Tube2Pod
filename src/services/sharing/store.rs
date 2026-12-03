use std::{
    fs,
    io::{self, Write},
    path::Path,
};

const SHARING_DIR: &str = "sharing";
const TOKEN_FILE: &str = "duckdns-token";

pub fn save_token(data_dir: &Path, token: &str) -> io::Result<()> {
    install_token(stage_token(data_dir, token.as_bytes())?, data_dir)
}

fn stage_token(data_dir: &Path, bytes: &[u8]) -> io::Result<tempfile::NamedTempFile> {
    let dir = data_dir.join(SHARING_DIR);
    fs::create_dir_all(&dir)?;
    // Stage privately and replace the old file only after the whole token is written.
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

fn token_path(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join(SHARING_DIR).join(TOKEN_FILE)
}

fn install_token(file: tempfile::NamedTempFile, data_dir: &Path) -> io::Result<()> {
    file.persist(token_path(data_dir))
        .map_err(|error| error.error)?;
    Ok(())
}

// Copy the old bytes privately before replacing the live file. Rollback only
// needs a rename (or removal), not another write when the disk may be full.
pub(super) fn replace_token(
    data_dir: &Path,
    token: &str,
) -> io::Result<Option<tempfile::NamedTempFile>> {
    let backup = match fs::read(token_path(data_dir)) {
        Ok(old) => Some(stage_token(data_dir, &old)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    save_token(data_dir, token)?;
    Ok(backup)
}

pub(super) fn restore_token(
    data_dir: &Path,
    backup: Option<tempfile::NamedTempFile>,
) -> io::Result<()> {
    match backup {
        Some(file) => install_token(file, data_dir),
        None => fs::remove_file(token_path(data_dir)),
    }
}

pub fn load_token(data_dir: &Path) -> Option<String> {
    fs::read_to_string(token_path(data_dir)).ok()
}

pub fn forget(data_dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(data_dir.join(SHARING_DIR)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_file_is_private_and_forgettable() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        let sharing = data_dir.join("sharing");
        let token_path = sharing.join("duckdns-token");
        let unrelated = data_dir.join("unrelated");
        let token = "11111111-2222-3333-4444-555555555555";
        let replacement = "abcdefab-cdef-abcd-1234-abcdefabcdef";
        assert!(load_token(data_dir).is_none());
        forget(data_dir).unwrap();

        save_token(data_dir, token).unwrap();
        assert_eq!(fs::read_to_string(&token_path).unwrap(), token);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&token_path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            fs::set_permissions(&token_path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        save_token(data_dir, replacement).unwrap();
        assert_eq!(load_token(data_dir).as_deref(), Some(replacement));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&token_path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        fs::create_dir(sharing.join("acme")).unwrap();
        fs::write(sharing.join("acme/cert"), b"test cert").unwrap();
        fs::write(&unrelated, b"keep this").unwrap();
        forget(data_dir).unwrap();
        assert!(load_token(data_dir).is_none());
        assert!(!sharing.exists());
        assert!(unrelated.is_file());
    }
}
