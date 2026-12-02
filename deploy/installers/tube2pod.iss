#ifndef Binary
#error Binary is required
#endif
#ifndef OutputDir
#error OutputDir is required
#endif
[Setup]
AppId={{A56FC2D1-5EBB-48E1-A8B0-6DDB59F8B171}
AppName=Tube2Pod
AppVersion=0.2.0
DefaultDirName={localappdata}\Programs\Tube2Pod
DefaultGroupName=Tube2Pod
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutputDir}
OutputBaseFilename=tube2pod-x86_64-pc-windows-msvc
Compression=lzma2
SolidCompression=yes
[Files]
Source: "{#Binary}"; DestDir: "{app}"; Flags: ignoreversion
[Icons]
Name: "{group}\Tube2Pod"; Filename: "{app}\tube2pod.exe"; Parameters: "--desktop"; WorkingDir: "{app}"
[Run]
Filename: "{app}\tube2pod.exe"; Parameters: "--desktop"; Description: "Mở Tube2Pod để hoàn tất thiết lập"; Flags: postinstall nowait skipifsilent
[Code]
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Code: Integer;
begin
  // A silent uninstall comes from the in-app helper, which removes the data itself.
  if (CurUninstallStep = usUninstall) and not UninstallSilent then
  begin
    if MsgBox('Xoá cả dữ liệu Tube2Pod (show, tập, file audio, công cụ đã tải)?', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
    begin
      if not Exec(ExpandConstant('{app}\tube2pod.exe'), '--uninstall-data --yes', '', SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then
      begin
        MsgBox('Không xoá được dữ liệu. Hãy tắt Tube2Pod rồi chạy lại trình gỡ.', mbError, MB_OK);
        Abort;
      end;
    end;
  end;
end;
