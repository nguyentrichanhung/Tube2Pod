#[cfg(unix)]
#[test]
fn desktop_opens_setup_with_existing_config() {
    use std::{fs, os::unix::fs::PermissionsExt, process::Command, time::Duration};
    let dir = tempfile::tempdir().unwrap();
    let browser = dir.path().join(if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    });
    let opened = dir.path().join("opened");
    fs::write(
        &browser,
        format!("#!/bin/sh\nprintf '%s' \"$1\" > '{}'\n", opened.display()),
    )
    .unwrap();
    fs::set_permissions(&browser, fs::Permissions::from_mode(0o755)).unwrap();
    let config = dir.path().join("settings with spaces.env");
    fs::write(
        &config,
        format!("DATA_DIR={}\n", dir.path().join("data space").display()),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_tube2pod"))
        .args(["--desktop", "--config"])
        .arg(&config)
        .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
        .spawn()
        .unwrap();
    for _ in 0..100 {
        if opened.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let url = fs::read_to_string(opened).unwrap_or_default();
    let _ = child.kill();
    let _ = child.wait();
    assert!(url.starts_with("http://localhost:"), "{url}");
}

#[cfg(unix)]
#[tokio::test]
async fn desktop_reuses_session_and_rejects_untrusted_control() {
    use std::{
        fs, net::TcpListener, os::unix::fs::PermissionsExt, process::Command, time::Duration,
    };
    #[path = "../src/test_tools.rs"]
    mod test_tools;
    let dir = tempfile::tempdir().unwrap();
    let browser = dir.path().join(if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    });
    let opened = dir.path().join("opened");
    fs::write(
        &browser,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$1\" >> '{}'\n",
            opened.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&browser, fs::Permissions::from_mode(0o755)).unwrap();
    let tool = test_tools::tool(dir.path(), "media tool", "ok");
    let owner = TcpListener::bind("127.0.0.1:0").unwrap();
    let config = dir.path().join("settings with spaces.env");
    fs::write(&config, format!("DATA_DIR={}\nYTDLP_PATH={}\nFFMPEG_PATH={}\nFFPROBE_PATH={}\nBIND_ADMIN=127.0.0.1:0\nBIND_PUBLIC=127.0.0.1:0\nBIND_LAN=127.0.0.1:0\nBIND_OWNER={}\n", dir.path().join("data space").display(), tool.display(), tool.display(), tool.display(), owner.local_addr().unwrap())).unwrap();
    let launch = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_tube2pod"));
        c.args(["--desktop", "--config"])
            .arg(&config)
            .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()));
        c
    };
    let mut child = launch().spawn().unwrap();
    for _ in 0..100 {
        if opened.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let address = fs::read_to_string(&opened).unwrap();
    let (base, token) = address.trim().split_once("/#").unwrap();
    let client = reqwest::Client::new();
    let url = format!("{base}/action");
    assert_eq!(
        client
            .post(&url)
            .header("x-desktop-action", "stop")
            .header("origin", "https://evil.example")
            .header("x-desktop-token", token)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    assert_eq!(
        client
            .post(&url)
            .header("x-desktop-action", "stop")
            .header("origin", base)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let mut last = String::new();
    for _ in 0..100 {
        last = client
            .get(format!("{base}/status"))
            .header("x-desktop-token", token)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        if last.contains("bind owner listener") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(last.contains("bind owner listener"), "{last}");
    let owner_addr = owner.local_addr().unwrap();
    drop(owner);
    assert!(launch().status().unwrap().success());
    for _ in 0..100 {
        last = client
            .get(format!("{base}/status"))
            .header("x-desktop-token", token)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        if last.contains("running") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(last.contains("running"), "{last}");
    assert!(launch().status().unwrap().success());
    for _ in 0..50 {
        if fs::read_to_string(&opened)
            .unwrap()
            .contains(&format!("http://localhost:{}", owner_addr.port()))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(fs::read_to_string(&opened)
        .unwrap()
        .contains(&format!("http://localhost:{}", owner_addr.port())));
    client
        .post(&url)
        .header("x-desktop-action", "stop")
        .header("origin", base)
        .header("x-desktop-token", token)
        .send()
        .await
        .unwrap();
    assert!(TcpListener::bind(owner_addr).is_ok());
    for action in ["stop", "install"] {
        let response = client
            .post(&url)
            .header("origin", base)
            .header("x-desktop-token", token)
            .header("x-desktop-action", action)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 409);
        assert!(TcpListener::bind(owner_addr).is_ok());
    }
    let response = client
        .post(&url)
        .header("origin", base)
        .header("x-desktop-token", token)
        .header("x-desktop-action", "start")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    for _ in 0..100 {
        last = client
            .get(format!("{base}/status"))
            .header("x-desktop-token", token)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        if last.contains("running") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(last.contains("running"), "{last}");
    client
        .post(&url)
        .header("origin", base)
        .header("x-desktop-token", token)
        .header("x-desktop-action", "stop")
        .send()
        .await
        .unwrap();
    assert!(launch().status().unwrap().success());
    for _ in 0..100 {
        last = client
            .get(format!("{base}/status"))
            .header("x-desktop-token", token)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        if last.contains("running") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(last.contains("running"), "{last}");
    client
        .post(&url)
        .header("x-desktop-action", "stop")
        .header("origin", base)
        .header("x-desktop-token", token)
        .send()
        .await
        .unwrap();
    let _ = child.kill();
    let _ = child.wait();
}

fn uninstall_command() -> std::process::Command {
    #[cfg(unix)]
    assert_ne!(
        rustix::process::geteuid().as_raw(),
        0,
        "run these tests as a regular user"
    );
    std::process::Command::new(env!("CARGO_BIN_EXE_tube2pod"))
}

#[test]
fn uninstall_data_refuses_while_running() {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let db = dir.path().join("tube2pod.db");
    std::fs::write(&db, "test data").unwrap();
    let lock = std::fs::File::create(dir.path().join("tube2pod.lock")).unwrap();
    fs2::FileExt::try_lock_exclusive(&lock).unwrap();
    for flag in ["--uninstall", "--uninstall-data"] {
        let output = uninstall_command()
            .args([flag, "--yes"])
            .env("DATA_DIR", dir.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("Hãy tắt Tube2Pod trước khi gỡ"), "{error}");
        assert_eq!(std::fs::read(&db).unwrap(), b"test data");
        assert_eq!(dir.path().read_dir().unwrap().count(), 2);
    }
}

#[test]
fn uninstall_data_purges_portable_dir() {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let data = dir.path().join("dữ liệu chung");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("tube2pod.db"), "test data").unwrap();
    std::fs::write(data.join("notes.txt"), "keep me").unwrap();
    std::fs::write(dir.path().join("app.env"), "DATA_DIR=dữ liệu chung\n").unwrap();
    let output = uninstall_command()
        .args(["--uninstall-data", "--config", "app.env", "--yes"])
        .current_dir(dir.path())
        .env_remove("DATA_DIR")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(std::fs::read(data.join("notes.txt")).unwrap(), b"keep me");
    assert_eq!(data.read_dir().unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn uninstall_portable_runs_from_a_temporary_copy_and_cleans_it_up() {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let data = dir.path().join("data");
    let copies = dir.path().join("helper copies");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&copies).unwrap();
    std::fs::write(data.join("tube2pod.db"), "test data").unwrap();
    let output = uninstall_command()
        .args(["--uninstall", "--yes"])
        .env("DATA_DIR", &data)
        .env("TMPDIR", &copies)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!data.exists());
    assert_eq!(copies.read_dir().unwrap().count(), 0);
    assert!(std::path::Path::new(env!("CARGO_BIN_EXE_tube2pod")).is_file());
    assert!(String::from_utf8_lossy(&output.stdout).contains("tự xoá thư mục đã giải nén"));
}

#[cfg(windows)]
#[test]
fn uninstall_refuses_unregistered_windows_uninstaller() {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join("tube2pod.db"), "test data").unwrap();
    let exe = dir.path().join("tube2pod.exe");
    let sibling = dir.path().join("unins000.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_tube2pod"), &exe).unwrap();
    std::fs::write(&sibling, "not the Tube2Pod uninstaller").unwrap();
    let message = "Không xác định được cách Tube2Pod được cài trên máy này. Hãy gỡ Tube2Pod trong Cài đặt Windows › Ứng dụng, rồi chạy lại Gỡ cài đặt nếu còn dữ liệu.";
    for flag in ["--uninstall", "--uninstall-data", "--uninstall-helper"] {
        let mut cmd = std::process::Command::new(&exe);
        cmd.arg(flag);
        if flag == "--uninstall-helper" {
            cmd.arg("--data-dir").arg(&data).arg("--exe").arg(&exe);
        } else {
            cmd.arg("--yes").env("DATA_DIR", &data);
        }
        let output = cmd.output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(String::from_utf8_lossy(&output.stderr).trim(), message);
        assert_eq!(
            std::fs::read(data.join("tube2pod.db")).unwrap(),
            b"test data"
        );
        assert_eq!(data.read_dir().unwrap().count(), 1);
        assert!(exe.is_file());
        assert!(sibling.is_file());
    }
}
