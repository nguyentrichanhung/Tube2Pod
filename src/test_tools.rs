use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

pub fn tool(dir: &Path, name: &str, scenario: &str) -> PathBuf {
    static CACHE: OnceLock<tempfile::TempDir> = OnceLock::new();
    let cache = CACHE.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let output = Command::new("rustc")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/media_tool.rs"))
            .args(["--edition=2021", "-o"])
            .arg(
                dir.path()
                    .join(format!("media-tool{}", std::env::consts::EXE_SUFFIX)),
            )
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        dir
    });
    let path = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    // Link the finished binary: a sibling fork can retain a writable copy FD until exec.
    // The cache and fixture directories both live under the test temp directory.
    if !path.exists() {
        std::fs::hard_link(
            cache
                .path()
                .join(format!("media-tool{}", std::env::consts::EXE_SUFFIX)),
            &path,
        )
        .unwrap();
    }
    std::fs::write(path.with_extension("scenario"), scenario).unwrap();
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[allow(
        dead_code,
        reason = "also included inside an integration test function"
    )]
    fn native_fixture_copies_records_arguments_and_fails() {
        let dir = tempfile::Builder::new()
            .prefix("fixture space ")
            .tempdir()
            .unwrap();
        let source = dir.path().join("source audio");
        let out = dir.path().join("output audio");
        std::fs::write(&source, b"source bytes").unwrap();
        let executable = tool(
            dir.path(),
            "media tool",
            &format!("conversion-copy\nsource={}", source.display()),
        );
        assert!(Command::new(&executable)
            .arg("-i")
            .arg(&source)
            .arg(&out)
            .status()
            .unwrap()
            .success());
        assert_eq!(std::fs::read(&out).unwrap(), b"source bytes");
        assert!(std::fs::read_to_string(executable.with_extension("args"))
            .unwrap()
            .contains(&format!("-i\n{}\n", source.display())));
        let other = tool(dir.path(), "other tool", "fail");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let identity = |path: &Path| {
                let metadata = std::fs::metadata(path).unwrap();
                (metadata.dev(), metadata.ino())
            };
            // The executable must be linked, not opened for writing in this test process.
            assert_eq!(identity(&executable), identity(&other));
        }
        assert_eq!(Command::new(&other).status().unwrap().code(), Some(7));
        tool(dir.path(), "media tool", "fail");
        assert_eq!(Command::new(&executable).status().unwrap().code(), Some(7));
    }
}
