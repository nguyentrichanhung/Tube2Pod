use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::Command,
};

const DEB_EXE: &str = "/usr/bin/tube2pod";
const MAC_APP: &str = "/Applications/Tube2Pod.app";
const MAC_PACKAGE_ID: &str = "org.tube2pod.desktop";

#[derive(Debug, PartialEq, Eq)]
pub enum InstallKind {
    WindowsInno { uninstaller: PathBuf },
    Deb,
    MacPkg { app: PathBuf },
    Systemd,
    Portable,
    Unknown,
}

pub fn detect(
    exe: &Path,
    os: &str,
    siblings: &[OsString],
    dpkg_owns_exe: bool,
    registered_sibling: Option<&OsStr>,
) -> InstallKind {
    let parent = exe.parent();
    match os {
        "windows" => {
            let mut kind = InstallKind::Portable;
            for name in siblings.iter().filter(|name| is_inno_uninstaller(name)) {
                if let Some(parent) =
                    parent.filter(|_| Some(name.as_os_str()) == registered_sibling)
                {
                    return InstallKind::WindowsInno {
                        uninstaller: parent.join(name),
                    };
                }
                kind = InstallKind::Unknown;
            }
            kind
        }
        "linux" if parent.is_some_and(|path| path.starts_with("/opt/tube2pod")) => {
            InstallKind::Systemd
        }
        "linux" if exe == Path::new(DEB_EXE) && dpkg_owns_exe => InstallKind::Deb,
        "macos" if parent.is_some_and(|path| path.starts_with(MAC_APP)) => InstallKind::MacPkg {
            app: PathBuf::from(MAC_APP),
        },
        _ => InstallKind::Portable,
    }
}

fn is_inno_uninstaller(name: &OsStr) -> bool {
    let name = name.to_string_lossy().to_ascii_lowercase();
    name.starts_with("unins") && name.ends_with(".exe") && !name.contains(['/', '\\', ':'])
}

pub fn current_kind(exe: &Path) -> InstallKind {
    let os = std::env::consts::OS;
    let dpkg_owns_exe = os == "linux"
        && exe == Path::new(DEB_EXE)
        && Command::new("dpkg")
            .arg("-S")
            .arg(exe)
            .output()
            .is_ok_and(|output| {
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).lines().any(|line| {
                        line.split_once(": ").is_some_and(|(owner, path)| {
                            path == DEB_EXE && owner.split(':').next() == Some("tube2pod")
                        })
                    })
            });
    confirm_kind(
        exe,
        os,
        dpkg_owns_exe,
        || {
            Command::new("/usr/sbin/pkgutil")
                .args(["--pkg-info", MAC_PACKAGE_ID])
                .output()
                .is_ok_and(|output| output.status.success())
        },
        registered_uninstall_strings,
    )
}

fn confirm_kind(
    exe: &Path,
    os: &str,
    dpkg_owns_exe: bool,
    mac_receipt: impl FnOnce() -> bool,
    inno_registry: impl FnOnce() -> Vec<String>,
) -> InstallKind {
    if os == "windows" {
        let Some(parent) = exe.parent() else {
            return InstallKind::Unknown;
        };
        let siblings = (|| -> std::io::Result<Vec<OsString>> {
            let mut siblings = Vec::new();
            for entry in parent.read_dir()? {
                let entry = entry?;
                let name = entry.file_name();
                if is_inno_uninstaller(&name) && !entry.file_type()?.is_dir() {
                    siblings.push(name);
                }
            }
            Ok(siblings)
        })();
        let Ok(siblings) = siblings else {
            return InstallKind::Unknown;
        };
        if siblings.is_empty() {
            return InstallKind::Portable;
        }
        let registered = inno_registry().iter().find_map(|value| {
            registered_inno_uninstaller(parent, value)
                .and_then(|path| path.file_name().map(OsStr::to_os_string))
                .filter(|name| siblings.contains(name))
        });
        return detect(exe, os, &siblings, dpkg_owns_exe, registered.as_deref());
    }
    match detect(exe, os, &[], dpkg_owns_exe, None) {
        InstallKind::MacPkg { .. } if !mac_receipt() => InstallKind::Portable,
        kind => kind,
    }
}

fn registered_inno_uninstaller(parent: &Path, value: &str) -> Option<PathBuf> {
    // Inno stores a path, not arguments we should pass on to the uninstaller.
    let value = value.trim();
    let path = value
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(value);
    let uninstaller = Path::new(path);
    if path.contains('"')
        || !uninstaller.is_absolute()
        || !is_inno_uninstaller(uninstaller.file_name()?)
        || !uninstaller.symlink_metadata().ok()?.is_file()
    {
        return None;
    }
    let uninstaller = uninstaller.canonicalize().ok()?;
    (uninstaller.parent()? == parent.canonicalize().ok()?).then_some(uninstaller)
}

#[cfg(windows)]
fn registered_uninstall_strings() -> Vec<String> {
    use std::{ffi::c_void, ptr::null_mut};
    use windows_sys::Win32::{
        Foundation::ERROR_SUCCESS,
        System::Registry::{
            RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ,
            RRF_SUBKEY_WOW6432KEY, RRF_SUBKEY_WOW6464KEY,
        },
    };

    // Match the AppId in deploy/installers/tube2pod.iss (a per-user install).
    let key: Vec<_> = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{A56FC2D1-5EBB-48E1-A8B0-6DDB59F8B171}_is1"
        .encode_utf16().chain([0]).collect();
    let name: Vec<_> = "UninstallString".encode_utf16().chain([0]).collect();
    let query = |hive, view, data: *mut c_void, size: &mut u32| {
        // SAFETY: key and name are NUL-terminated; data is null for the size query
        // or points to a writable buffer of *size bytes.
        unsafe {
            RegGetValueW(
                hive,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ | view,
                null_mut(),
                data,
                size,
            )
        }
    };
    let read = |hive, view| {
        let mut size = 0;
        if query(hive, view, null_mut(), &mut size) != ERROR_SUCCESS || size == 0 || size % 2 != 0 {
            return None;
        }
        let mut value = vec![0u16; (size / 2) as usize];
        if query(hive, view, value.as_mut_ptr().cast(), &mut size) != ERROR_SUCCESS {
            return None;
        }
        String::from_utf16(&value[..value.iter().position(|&unit| unit == 0)?]).ok()
    };
    let mut values = Vec::new();
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for view in [RRF_SUBKEY_WOW6432KEY, RRF_SUBKEY_WOW6464KEY] {
            values.extend(read(hive, view));
        }
    }
    values
}

#[cfg(not(windows))]
fn registered_uninstall_strings() -> Vec<String> {
    Vec::new()
}

pub fn removal_command(kind: &InstallKind, interactive: bool) -> Option<Command> {
    let command = match kind {
        InstallKind::WindowsInno { uninstaller } => {
            let mut command = Command::new(uninstaller);
            if let Some(parent) = uninstaller
                .parent()
                .filter(|path| !path.as_os_str().is_empty())
            {
                command.current_dir(parent);
            }
            command.args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"]);
            command
        }
        InstallKind::Deb => {
            let mut command = Command::new(if interactive { "sudo" } else { "pkexec" });
            command.args(["dpkg", "-r", "tube2pod"]);
            command
        }
        InstallKind::MacPkg { app } if interactive => {
            let mut command = Command::new("sudo");
            command.args([
                "sh",
                "-c",
                r#"rm -rf "$1" && pkgutil --forget org.tube2pod.desktop"#,
                "sh",
            ]);
            command.arg(app);
            command
        }
        InstallKind::MacPkg { app } => {
            let escaped = app.to_str()?.replace('\\', "\\\\").replace('"', "\\\"");
            let script = format!(
                r#"do shell script "rm -rf " & quoted form of "{escaped}" & " && pkgutil --forget org.tube2pod.desktop" with administrator privileges"#
            );
            let mut command = Command::new("osascript");
            command.args(["-e", &script]);
            command
        }
        InstallKind::Systemd | InstallKind::Portable | InstallKind::Unknown => return None,
    };
    Some(command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        ffi::OsStr,
        path::{Path, PathBuf},
    };

    #[test]
    fn detects_each_install_kind() {
        assert_eq!(
            detect(
                Path::new("/opt/tube2pod/bin/tube2pod"),
                "linux",
                &[],
                false,
                None
            ),
            InstallKind::Systemd
        );
        let deb_exe = Path::new("/usr/bin/tube2pod");
        assert_eq!(detect(deb_exe, "linux", &[], true, None), InstallKind::Deb);
        assert_eq!(
            detect(deb_exe, "linux", &[], false, None),
            InstallKind::Portable
        );
        assert_eq!(
            detect(
                Path::new("/Applications/Tube2Pod.app/Contents/MacOS/tube2pod"),
                "macos",
                &[],
                false,
                None,
            ),
            InstallKind::MacPkg {
                app: PathBuf::from("/Applications/Tube2Pod.app")
            }
        );
        assert_eq!(
            detect(
                Path::new("/opt/tube2pod-backup/tube2pod"),
                "linux",
                &[],
                false,
                None,
            ),
            InstallKind::Portable
        );
        assert_eq!(
            detect(
                Path::new("/Applications/Tube2Pod.app.backup/tube2pod"),
                "macos",
                &[],
                false,
                None,
            ),
            InstallKind::Portable
        );
        assert!(removal_command(&InstallKind::Portable, true).is_none());
        assert!(removal_command(&InstallKind::Systemd, false).is_none());
        assert!(removal_command(&InstallKind::Unknown, false).is_none());
    }

    #[test]
    fn detects_windows_install_kind_from_siblings_and_registration() {
        let exe = Path::new("install/tube2pod.exe");
        let siblings = ["Unins000.EXE".into(), "unins001.exe".into()];
        for (files, registered, expected) in [
            (
                siblings.as_slice(),
                Some("unins001.exe"),
                InstallKind::WindowsInno {
                    uninstaller: Path::new("install").join("unins001.exe"),
                },
            ),
            (&siblings[..1], Some("unins001.exe"), InstallKind::Unknown),
            (&siblings[..1], None, InstallKind::Unknown),
            (&[], Some("unins001.exe"), InstallKind::Portable),
            (&[], None, InstallKind::Portable),
        ] {
            assert_eq!(
                detect(exe, "windows", files, false, registered.map(OsStr::new)),
                expected
            );
        }
    }

    #[test]
    fn mac_app_requires_a_package_receipt_at_runtime() {
        let exe = Path::new("/Applications/Tube2Pod.app/Contents/MacOS/tube2pod");
        assert_eq!(
            confirm_kind(exe, "macos", false, || false, Vec::new),
            InstallKind::Portable
        );
        assert_eq!(
            confirm_kind(exe, "macos", false, || true, Vec::new),
            InstallKind::MacPkg {
                app: PathBuf::from("/Applications/Tube2Pod.app")
            }
        );
    }

    #[test]
    fn windows_registry_only_accepts_a_local_inno_uninstaller() {
        let temp = tempfile::tempdir().unwrap();
        let installed = temp.path().join("Nguyễn Văn");
        std::fs::create_dir(&installed).unwrap();
        let exe = installed.join("tube2pod.exe");
        let local = installed.join("unins000.exe");
        let foreign = temp.path().join("unins000.exe");
        let unrelated = installed.join("other.exe");
        for path in [&exe, &local, &foreign, &unrelated] {
            std::fs::write(path, "fixture").unwrap();
        }
        let by_registry =
            |value: String| confirm_kind(&exe, "windows", false, || false, || vec![value]);
        assert_eq!(
            by_registry(format!("\"{}\"", local.display())),
            InstallKind::WindowsInno {
                uninstaller: local.clone()
            }
        );
        for value in [
            format!("\"{}\"", foreign.display()),
            format!("\"{}\"", unrelated.display()),
            format!("\"{}\" /OTHER", local.display()),
            "unins000.exe".into(),
        ] {
            assert_eq!(by_registry(value), InstallKind::Unknown);
        }
    }

    #[test]
    fn windows_only_authorizes_a_registered_uninstaller() {
        let temp = tempfile::tempdir().unwrap();
        let exe = temp.path().join("tube2pod.exe");
        let other = temp.path().join("unins000.exe");
        let registered = temp.path().join("unins001.exe");
        for path in [&exe, &other, &registered] {
            std::fs::write(path, "fixture").unwrap();
        }
        let classify = |entries| confirm_kind(&exe, "windows", false, || false, || entries);
        let registration = format!("\"{}\"", registered.display());
        assert_eq!(
            classify(vec!["unins000.exe".into(), registration.clone()]),
            InstallKind::WindowsInno {
                uninstaller: registered.clone()
            }
        );
        assert_eq!(classify(vec![]), InstallKind::Unknown);

        std::fs::remove_file(registered).unwrap();
        assert_eq!(classify(vec![registration.clone()]), InstallKind::Unknown);
        std::fs::remove_file(other).unwrap();
        assert_eq!(classify(vec![registration]), InstallKind::Portable);
        assert_eq!(classify(vec![]), InstallKind::Portable);
    }

    #[test]
    fn windows_uninstaller_runs_in_the_install_directory() {
        let install_dir = Path::new("install/Tube2Pod");
        let command = removal_command(
            &InstallKind::WindowsInno {
                uninstaller: install_dir.join("unins000.exe"),
            },
            false,
        )
        .unwrap();
        assert_eq!(command.get_current_dir(), Some(install_dir));
    }

    #[test]
    fn deb_uses_pkexec_in_gui_and_sudo_in_terminal() {
        for (interactive, program) in [(false, "pkexec"), (true, "sudo")] {
            let command = removal_command(&InstallKind::Deb, interactive).unwrap();
            assert_eq!(command.get_program(), program);
            assert_eq!(
                command.get_args().collect::<Vec<_>>(),
                ["dpkg", "-r", "tube2pod"]
            );
        }
    }

    #[test]
    fn mac_app_path_with_quote_is_escaped() {
        for (path, escaped) in [
            (
                r#"/Applications/Tube2Pod "x".app"#,
                r#"/Applications/Tube2Pod \"x\".app"#,
            ),
            (
                r#"/Applications/o'neil\Tube2Pod "x".app"#,
                r#"/Applications/o'neil\\Tube2Pod \"x\".app"#,
            ),
        ] {
            let kind = InstallKind::MacPkg {
                app: PathBuf::from(path),
            };
            let gui = removal_command(&kind, false).unwrap();
            assert_eq!(gui.get_program(), "osascript");
            let args = gui.get_args().collect::<Vec<_>>();
            let script = format!(
                r#"do shell script "rm -rf " & quoted form of "{escaped}" & " && pkgutil --forget org.tube2pod.desktop" with administrator privileges"#
            );
            assert_eq!(args, [OsStr::new("-e"), OsStr::new(&script)]);

            let terminal = removal_command(&kind, true).unwrap();
            assert_eq!(terminal.get_program(), "sudo");
            assert_eq!(
                terminal.get_args().collect::<Vec<_>>(),
                [
                    "sh",
                    "-c",
                    r#"rm -rf "$1" && pkgutil --forget org.tube2pod.desktop"#,
                    "sh",
                    path
                ]
            );
        }
    }

    #[test]
    fn windows_uninstaller_path_with_unicode_spaces_is_one_argument() {
        let path = r"C:\Users\Nguyễn Văn\AppData\Local\Programs\Tube2Pod\unins000.exe";
        let kind = InstallKind::WindowsInno {
            uninstaller: PathBuf::from(path),
        };
        let command = removal_command(&kind, false).unwrap();
        assert_eq!(command.get_program(), path);
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"]
        );
    }
}
