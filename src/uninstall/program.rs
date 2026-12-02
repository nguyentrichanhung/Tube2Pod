use std::{
    path::{Path, PathBuf},
    process::Command,
};

const DEB_EXE: &str = "/usr/bin/tube2pod";
const MAC_APP: &str = "/Applications/Tube2Pod.app";

#[derive(Debug, PartialEq, Eq)]
pub enum InstallKind {
    WindowsInno { uninstaller: PathBuf },
    Deb,
    MacPkg { app: PathBuf },
    Systemd,
    Portable,
}

pub fn detect(exe: &Path, os: &str, siblings: &[String], dpkg_owns_exe: bool) -> InstallKind {
    let parent = exe.parent();
    match os {
        "windows" => {
            if let (Some(parent), Some(name)) = (
                parent,
                siblings.iter().find(|name| {
                    let name = name.to_ascii_lowercase();
                    name.starts_with("unins")
                        && name.ends_with(".exe")
                        && !name.contains(['/', '\\', ':'])
                }),
            ) {
                InstallKind::WindowsInno {
                    uninstaller: parent.join(name),
                }
            } else {
                InstallKind::Portable
            }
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

pub fn current_kind(exe: &Path) -> InstallKind {
    let os = std::env::consts::OS;
    let siblings = if os == "windows" {
        exe.parent()
            .and_then(|parent| std::fs::read_dir(parent).ok())
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|ty| ty.is_file()))
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect()
    } else {
        Vec::new()
    };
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
    detect(exe, os, &siblings, dpkg_owns_exe)
}

pub fn removal_command(kind: &InstallKind, interactive: bool) -> Option<Command> {
    let command = match kind {
        InstallKind::WindowsInno { uninstaller } => {
            let mut command = Command::new(uninstaller);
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
        InstallKind::Systemd | InstallKind::Portable => return None,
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
        let windows_exe = Path::new("install/tube2pod.exe");
        let siblings = ["uninstall.txt".into(), "unins000.exe".into()];
        assert_eq!(
            detect(windows_exe, "windows", &siblings, false),
            InstallKind::WindowsInno {
                uninstaller: PathBuf::from("install").join("unins000.exe"),
            }
        );
        assert_eq!(
            detect(windows_exe, "windows", &siblings[..1], false),
            InstallKind::Portable
        );
        assert_eq!(
            detect(Path::new("/opt/tube2pod/bin/tube2pod"), "linux", &[], false),
            InstallKind::Systemd
        );
        let deb_exe = Path::new("/usr/bin/tube2pod");
        assert_eq!(detect(deb_exe, "linux", &[], true), InstallKind::Deb);
        assert_eq!(detect(deb_exe, "linux", &[], false), InstallKind::Portable);
        assert_eq!(
            detect(
                Path::new("/Applications/Tube2Pod.app/Contents/MacOS/tube2pod"),
                "macos",
                &[],
                false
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
                false
            ),
            InstallKind::Portable
        );
        assert_eq!(
            detect(
                Path::new("/Applications/Tube2Pod.app.backup/tube2pod"),
                "macos",
                &[],
                false
            ),
            InstallKind::Portable
        );
        assert!(removal_command(&InstallKind::Portable, true).is_none());
        assert!(removal_command(&InstallKind::Systemd, false).is_none());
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
