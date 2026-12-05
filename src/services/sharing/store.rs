use std::{fs, io, path::Path};

pub fn forget(data_dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(data_dir.join("sharing")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forget_removes_sharing_directory_only() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        let sharing = data_dir.join("sharing");
        let unrelated = data_dir.join("unrelated");
        forget(data_dir).unwrap();
        fs::create_dir_all(sharing.join("acme")).unwrap();
        fs::write(sharing.join("acme/cert"), b"test cert").unwrap();
        fs::write(&unrelated, b"keep this").unwrap();
        forget(data_dir).unwrap();
        assert!(!sharing.exists());
        assert!(unrelated.is_file());
    }
}
