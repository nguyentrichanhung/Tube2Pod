use super::{
    program::{current_kind, removal_command, InstallKind},
    purge::{acquire_locks, data_identity, LockedData, PurgeReport},
};
use crate::launch;
use anyhow::{bail, Context};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::{self, Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

pub const UNKNOWN_INSTALL: &str = "Không xác định được cách Tube2Pod được cài trên máy này. Hãy gỡ Tube2Pod trong Cài đặt Windows › Ứng dụng, rồi chạy lại Gỡ cài đặt nếu còn dữ liệu.";
const PARTIAL_REMOVAL: &str =
    "Gỡ chưa hoàn tất; dữ liệu vẫn còn. Cài lại Tube2Pod rồi gỡ lại để dọn sạch.";
const HELPER_PREFIX: &str = "tube2pod-uninstall-";
const CHECK_INTERVAL: Duration = Duration::from_millis(200);

pub struct HelperArgs {
    pub data_dir: PathBuf,
    pub data_identity: Option<OsString>,
    pub exe: PathBuf,
    pub config: Option<PathBuf>,
    pub interactive: bool,
}

#[cfg(unix)]
fn refuse_root(uid: u32) -> Result<(), String> {
    if uid == 0 {
        Err("Đừng chạy bằng sudo; Tube2Pod sẽ tự hỏi mật khẩu khi cần".into())
    } else {
        Ok(())
    }
}

fn check_user() -> anyhow::Result<()> {
    #[cfg(unix)]
    for uid in [rustix::process::getuid(), rustix::process::geteuid()] {
        refuse_root(uid.as_raw()).map_err(anyhow::Error::msg)?;
    }
    Ok(())
}

pub fn locks_free(dir: &Path) -> bool {
    acquire_locks(dir).is_ok()
}

pub fn wait_for_locks(dir: &Path, timeout: Duration) -> anyhow::Result<()> {
    if wait_until(timeout, || locks_free(dir).then_some(())).is_none() {
        bail!("Tube2Pod chưa thoát hẳn");
    }
    Ok(())
}

fn wait_until<T>(timeout: Duration, mut ready: impl FnMut() -> Option<T>) -> Option<T> {
    let start = Instant::now();
    loop {
        if let Some(result) = ready() {
            return Some(result);
        }
        let remaining = timeout.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return None;
        }
        thread::sleep(remaining.min(CHECK_INTERVAL));
    }
}

fn helper_name() -> String {
    format!("tube2pod{}", env::consts::EXE_SUFFIX)
}

fn detach(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
}

pub fn spawn_helper(
    data_dir: &Path,
    exe: &Path,
    config: Option<&Path>,
    interactive: bool,
) -> anyhow::Result<()> {
    check_user()?;
    let identity = data_identity(data_dir, env::home_dir().as_deref())?;
    spawn_confirmed_helper(data_dir, &identity, exe, config, interactive)
}

fn spawn_confirmed_helper(
    data_dir: &Path,
    identity: &str,
    exe: &Path,
    config: Option<&Path>,
    interactive: bool,
) -> anyhow::Result<()> {
    let data_dir =
        path::absolute(data_dir).context("Không xác định được đường dẫn thư mục dữ liệu")?;
    let exe = path::absolute(exe).context("Không xác định được đường dẫn chương trình")?;
    let config = config
        .map(path::absolute)
        .transpose()
        .context("Không xác định được đường dẫn cấu hình")?;
    let dir = env::temp_dir()
        .canonicalize()
        .context("Không tìm được thư mục tạm")?
        .join(format!("{HELPER_PREFIX}{}", uuid::Uuid::new_v4()));
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(&dir)
        .context("Không tạo được thư mục tạm để gỡ Tube2Pod")?;
    let copy = dir.join(helper_name());
    let result = (|| {
        fs::copy(&exe, &copy).context("Không chép được chương trình gỡ Tube2Pod")?;
        let mut command = Command::new(&copy);
        command
            .arg("--uninstall-helper")
            .arg("--data-dir")
            .arg(data_dir)
            .arg("--data-identity")
            .arg(identity)
            .arg("--exe")
            .arg(exe);
        if let Some(config) = config {
            command.arg("--config").arg(config);
        }
        if interactive {
            command.arg("--interactive");
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                // Stay in the foreground so sudo can prompt; close the original image and locks.
                return Err(command.exec()).context("Không chạy được chương trình gỡ Tube2Pod");
            }
        } else {
            detach(&mut command);
        }
        command
            .spawn()
            .context("Không chạy được chương trình gỡ Tube2Pod")?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(copy);
        let _ = fs::remove_dir(dir);
    }
    result
}

fn cleanup_helper() -> io::Result<()> {
    let exe = env::current_exe()?;
    let Some(dir) = exe.parent() else {
        return Ok(());
    };
    let tmp = path::absolute(env::temp_dir())?;
    let Some(folder) = dir.file_name().and_then(|name| name.to_str()) else {
        return Ok(());
    };
    if exe
        .file_name()
        .is_none_or(|name| name != helper_name().as_str())
        || !folder
            .strip_prefix(HELPER_PREFIX)
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
        || dir.parent().map(Path::canonicalize).transpose()?.as_deref()
            != Some(tmp.canonicalize()?.as_path())
    {
        return Ok(());
    }
    #[cfg(unix)]
    {
        fs::remove_file(&exe)?;
        fs::remove_dir(dir)?;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Delayed expansion keeps characters from the temp path out of cmd's command syntax.
        let mut cleanup = Command::new("cmd.exe");
        cleanup.args(["/D", "/V:ON", "/C"]).raw_arg(
            r#"ping -n 3 127.0.0.1 >NUL & del /F /Q "!T2P_UNINSTALL_TMP!\tube2pod.exe" & rd "!T2P_UNINSTALL_TMP!""#,
        ).env("T2P_UNINSTALL_TMP", tmp.join(folder));
        detach(&mut cleanup);
        cleanup.spawn()?;
    }
    Ok(())
}

fn ensure_supported(kind: &InstallKind) -> anyhow::Result<()> {
    match kind {
        InstallKind::Unknown => bail!("{UNKNOWN_INSTALL}"),
        InstallKind::Systemd => bail!(
            "Hãy gỡ bản cài máy chủ bằng lệnh sudo sh /opt/tube2pod/uninstall-linux-x86_64.sh"
        ),
        _ => Ok(()),
    }
}

fn is_missing(path: &Path) -> bool {
    matches!(path.symlink_metadata(), Err(error) if error.kind() == io::ErrorKind::NotFound)
}

fn remove_program(args: &HelperArgs, kind: &InstallKind) -> anyhow::Result<()> {
    if !args.interactive && *kind == InstallKind::Portable {
        bail!("Không xác nhận được gói cài đặt Tube2Pod; dữ liệu sẽ không bị xoá.");
    }
    let Some(mut command) = removal_command(kind, args.interactive) else {
        return Ok(());
    };
    if args.interactive && !matches!(kind, InstallKind::WindowsInno { .. }) {
        let status = wait_ignoring_interrupt(&mut command).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                anyhow::anyhow!("Không chạy được trình gỡ cài đặt")
            } else {
                anyhow::anyhow!("Không theo dõi được trình gỡ cài đặt")
            }
        })?;
        if !status.success() {
            bail!("Trình gỡ cài đặt bị huỷ hoặc không hoàn tất");
        }
        return Ok(());
    }
    let mut child = command.spawn().map_err(|error| {
        if kind == &InstallKind::Deb && !args.interactive && error.kind() == io::ErrorKind::NotFound {
            anyhow::anyhow!("Không mở được hộp thoại xin quyền. Hãy chạy tube2pod --uninstall trong cửa sổ dòng lệnh.")
        } else {
            anyhow::anyhow!("Không chạy được trình gỡ cài đặt")
        }
    })?;
    if let InstallKind::WindowsInno { uninstaller } = kind {
        // Inno moves the operation to a temporary process, so the initial exit code isn't final.
        if wait_until(Duration::from_secs(120), || {
            let _ = child.try_wait();
            (is_missing(&args.exe) && is_missing(uninstaller)).then_some(())
        })
        .is_none()
        {
            bail!("Hết thời gian chờ trình gỡ cài đặt");
        }
    } else if !child
        .wait()
        .context("Không theo dõi được trình gỡ cài đặt")?
        .success()
    {
        bail!("Trình gỡ cài đặt bị huỷ hoặc không hoàn tất");
    }
    Ok(())
}

/// Runs a terminal-mode removal command. Ctrl+C at the sudo prompt reaches the whole
/// foreground group; the helper ignores it so it can record the failure and clean up,
/// while the child gets default handling back and is the one that cancels.
fn wait_ignoring_interrupt(command: &mut Command) -> io::Result<std::process::ExitStatus> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: signal() is async-signal-safe; pre_exec runs only it in the forked child.
        unsafe {
            command.pre_exec(|| {
                libc::signal(libc::SIGINT, libc::SIG_DFL);
                Ok(())
            });
        }
        // SAFETY: changes this process's SIGINT disposition; restored below on every path.
        let previous = unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
        let status = command.spawn().and_then(|mut child| child.wait());
        // SAFETY: restores the disposition saved above.
        unsafe { libc::signal(libc::SIGINT, previous) };
        status
    }
    #[cfg(not(unix))]
    {
        command.spawn()?.wait()
    }
}

fn report_purge(report: PurgeReport) {
    println!("Đã xoá {} mục dữ liệu của Tube2Pod.", report.removed.len());
    for path in report.kept {
        println!("Giữ lại: {}", path.display());
    }
}

fn confirm(data: &Path, locked: &LockedData) -> anyhow::Result<()> {
    let entries = locked.preview()?;
    println!(
        "Sẽ xoá các mục dữ liệu Tube2Pod sau trong {}:",
        data.display()
    );
    let mut total = 0u64;
    for (path, bytes) in entries {
        println!("- {} ({bytes} byte)", path.display());
        total = total.saturating_add(bytes);
    }
    println!("Tổng dung lượng sẽ xoá: {total} byte");
    print!("Gõ YES để xác nhận: ");
    io::stdout()
        .flush()
        .context("Không hiển thị được câu hỏi xác nhận")?;
    let mut answer = String::new();
    io::stdin()
        .read_line(&mut answer)
        .context("Không đọc được câu trả lời")?;
    if answer.trim() != "YES" {
        bail!("Đã huỷ gỡ Tube2Pod");
    }
    Ok(())
}

fn run_helper_inner(args: &HelperArgs) -> anyhow::Result<()> {
    ensure_supported(&current_kind(&args.exe))?;
    let home = env::home_dir();
    let identity = args
        .data_identity
        .as_deref()
        .context("Chưa xác nhận thư mục dữ liệu sẽ xoá")?;
    let locked = wait_until(Duration::from_secs(60), || {
        LockedData::try_acquire_confirmed(&args.data_dir, home.as_deref(), identity).transpose()
    })
    .context("Tube2Pod chưa thoát hẳn")??;
    let kind = current_kind(&args.exe);
    ensure_supported(&kind)?;
    let mut program_failed = false;
    let result = locked.uninstall(|| {
        if let Err(error) = remove_program(args, &kind) {
            program_failed = true;
            if is_missing(&args.exe) {
                bail!("{PARTIAL_REMOVAL}");
            }
            return Err(error);
        }
        Ok(())
    });
    match result {
        Ok(report) => {
            if args.interactive {
                report_purge(report);
                if kind == InstallKind::Portable {
                    println!("Bạn có thể tự xoá thư mục đã giải nén của Tube2Pod.");
                }
            }
            Ok(())
        }
        Err(error) => {
            if program_failed && !args.interactive && args.exe.is_file() {
                let mut command = Command::new(&args.exe);
                command.arg("--desktop").env("DATA_DIR", &args.data_dir);
                if let Some(config) = &args.config {
                    command.arg("--config").arg(config);
                }
                detach(&mut command);
                if command.spawn().is_err() {
                    return Err(error.context("Không mở lại được Tube2Pod"));
                }
            }
            Err(error)
        }
    }
}

pub fn run_helper(mut args: HelperArgs) -> anyhow::Result<()> {
    check_user()?;
    let result = (|| {
        args.data_dir = path::absolute(&args.data_dir)
            .context("Không xác định được đường dẫn thư mục dữ liệu")?;
        args.exe =
            path::absolute(&args.exe).context("Không xác định được đường dẫn chương trình")?;
        run_helper_inner(&args)
    })();
    let cleanup = cleanup_helper().context("Không dọn được bản tạm của chương trình gỡ");
    result.and(cleanup)
}

pub fn run_cli(mode: &str, mut args: impl Iterator<Item = OsString>) -> anyhow::Result<()> {
    check_user()?;
    let helper = mode == "--uninstall-helper";
    let mut config = None;
    let mut data = None;
    let mut data_identity = None;
    let mut exe = None;
    let mut yes = false;
    let mut interactive = false;
    while let Some(flag) = args.next() {
        let target = match flag.to_str() {
            Some("--config") if config.is_none() => &mut config,
            Some("--data-dir") if helper && data.is_none() => &mut data,
            Some("--data-identity") if helper && data_identity.is_none() => {
                data_identity = Some(
                    args.next()
                        .context("Chưa xác nhận thư mục dữ liệu sẽ xoá")?,
                );
                continue;
            }
            Some("--exe") if helper && exe.is_none() => &mut exe,
            Some("--yes") if !helper && !yes => {
                yes = true;
                continue;
            }
            Some("--interactive") if helper && !interactive => {
                interactive = true;
                continue;
            }
            _ => bail!("Tuỳ chọn gỡ cài đặt không hợp lệ"),
        };
        *target = Some(PathBuf::from(args.next().context("Thiếu đường dẫn")?));
    }
    if helper {
        return run_helper(HelperArgs {
            data_dir: data.context("Thiếu thư mục dữ liệu")?,
            data_identity,
            exe: exe.context("Thiếu đường dẫn chương trình")?,
            config,
            interactive,
        });
    }
    let exe = env::current_exe().context("Không tìm được chương trình Tube2Pod")?;
    ensure_supported(&current_kind(&exe))?;
    let values = config
        .as_deref()
        .map(launch::load_file)
        .transpose()
        .context("Không đọc được tệp cấu hình")?
        .unwrap_or_default();
    let data = launch::resolve_data_dir(|key| {
        env::var(key)
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| values.get(key).cloned())
    })?;
    let home = env::home_dir();
    let locked = LockedData::acquire(&data, home.as_deref())?;
    if !yes {
        confirm(&data, &locked)?;
    }
    if mode == "--uninstall-data" {
        report_purge(locked.purge()?);
        return Ok(());
    }
    locked.revalidate()?;
    spawn_confirmed_helper(
        &data,
        &locked.data_identity()?,
        &exe,
        config.as_deref(),
        true,
    )?;
    // On Windows the original image must exit before Inno can remove it.
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_uninstall_never_purges_if_the_install_became_portable() {
        let dir = tempfile::tempdir().unwrap();
        let mut args = HelperArgs {
            data_dir: dir.path().into(),
            data_identity: None,
            exe: dir.path().join("tube2pod"),
            config: None,
            interactive: false,
        };
        assert!(remove_program(&args, &InstallKind::Portable).is_err());
        args.interactive = true;
        assert!(remove_program(&args, &InstallKind::Portable).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn interrupt_during_terminal_removal_cancels_child_not_helper() {
        // The child interrupts this (test) process, as Ctrl+C at a sudo prompt would.
        let mut command = Command::new("sh");
        command.args(["-c", "kill -INT $PPID; sleep 0.2; exit 130"]);
        let status = wait_ignoring_interrupt(&mut command).unwrap();
        assert!(!status.success());
        // Still alive here, and the disposition is back to default for later code.
        let current = unsafe { libc::signal(libc::SIGINT, libc::SIG_DFL) };
        assert_eq!(current, libc::SIG_DFL);
    }

    #[test]
    fn wait_for_locks_times_out_while_lock_is_held() {
        let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        for name in ["tube2pod.lock", "desktop.lock"] {
            let _lock = crate::lock::acquire(&dir.path().join(name)).unwrap();
            assert!(wait_for_locks(dir.path(), Duration::from_millis(300)).is_err());
        }
    }

    #[test]
    fn wait_for_locks_returns_after_release() {
        let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let lock = crate::lock::acquire(&dir.path().join("tube2pod.lock")).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(lock);
        });
        assert!(wait_for_locks(dir.path(), Duration::from_secs(2)).is_ok());
        release.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn uninstall_refuses_root() {
        assert_eq!(
            refuse_root(0).unwrap_err(),
            "Đừng chạy bằng sudo; Tube2Pod sẽ tự hỏi mật khẩu khi cần"
        );
        assert!(refuse_root(1000).is_ok());
    }
}
