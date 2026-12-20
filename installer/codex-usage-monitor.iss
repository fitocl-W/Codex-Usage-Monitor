; Codex 用量监视器 安装脚本（Inno Setup 6）
; 由 build.ps1 调用：ISCC /DAppVersion=x.y.z /DStageDir=<暂存目录> installer\codex-usage-monitor.iss
; 暂存目录内容：codex-usage-monitor.exe、app.ico、LICENSE、NOTICE.md、fonts\*-OFL.txt。
;
; 升级机制：安装包通过 AppGuid 在注册表中找到旧版本，自动沿用原安装目录与上次的选项。
; !!! AppGuid 一旦发布就永远不要修改，否则新安装包会找不到旧版本 !!!
; 测试时可用 /DAppGuid=<临时 GUID> 和 /DShortcutRoot=<目录> 覆盖，避免影响真实安装与桌面。

#ifndef AppVersion
  #error AppVersion 未定义，请通过 build.ps1 构建
#endif
#ifndef AppGuid
  #define AppGuid "AB8CC18B-CFE1-469B-95F4-E54ADF8C170F"
#endif
#ifndef StageDir
  #error StageDir 未定义，请通过 build.ps1 构建
#endif
#define AppName "Codex 用量监视器"
#define AppExe "codex-usage-monitor.exe"

[Setup]
AppId={{{#AppGuid}}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=fitocl-W
DefaultDirName={autopf}\Codex Usage Monitor
DisableProgramGroupPage=yes
DisableWelcomePage=no
; 目录页始终显示，默认填入旧版本的安装目录：
;   保持原目录 -> 覆盖升级；换成新目录 -> 在新位置完整安装
DisableDirPage=no
UsePreviousAppDir=yes
UsePreviousTasks=yes
DirExistsWarning=no
; 监视器状态、外观设置与 Codex 本身都按用户存放，因此只做当前用户安装，
; 无需管理员权限；{autopf} 此时为 %LOCALAPPDATA%\Programs。
PrivilegesRequired=lowest
OutputDir=..\dist
OutputBaseFilename=CodexUsageMonitorSetup-{#AppVersion}
SetupIconFile=app.ico
UninstallDisplayIcon={app}\app.ico
UninstallDisplayName={#AppName}
WizardStyle=modern
WizardImageFile=wizard-164.bmp,wizard-246.bmp,wizard-328.bmp
WizardSmallImageFile=wizard-small-55.bmp,wizard-small-83.bmp,wizard-small-110.bmp
Compression=lzma2/ultra64
SolidCompression=yes
; codex-usage-monitor.exe 为 x64；Windows 11 ARM 也能运行 x64 程序。
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
; 覆盖升级时自动关闭正在运行的监视器后台（它占用 codex-usage-monitor.exe；
; 从 1.x 升级时则是 runtime\node.exe，见 RegisterExtraCloseApplicationsResources）。
CloseApplications=yes
RestartApplications=no
VersionInfoVersion={#AppVersion}
VersionInfoDescription={#AppName} 安装程序

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式(&D)"

[Files]
Source: "{#StageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[InstallDelete]
; 覆盖安装时清理旧版本的文件。1.x 由 VBScript、PowerShell 脚本与自带的 Node.js 组成，
; 2.0 起只有一个 exe，因此旧的脚本、界面资源、运行时与配置全部删除。
Type: filesandordirs; Name: "{app}\assets"
Type: filesandordirs; Name: "{app}\scripts"
Type: filesandordirs; Name: "{app}\runtime"
Type: filesandordirs; Name: "{app}\config"
Type: filesandordirs; Name: "{app}\fonts"
Type: files; Name: "{app}\install.ps1"
Type: files; Name: "{app}\VERSION"
Type: files; Name: "{app}\README.md"

[Run]
Filename: "{app}\{#AppExe}"; WorkingDir: "{app}"; Description: "立即启动"; Flags: nowait postinstall skipifsilent

#ifdef ShortcutRoot
  #define DesktopDir ShortcutRoot + "\desktop"
  #define ProgramsDir ShortcutRoot + "\programs"
#else
  #define DesktopDir "{userdesktop}"
  #define ProgramsDir "{userprograms}"
#endif

[UninstallRun]
; 先停止监视器后台并从 Codex 界面移除入口，再只删除本工具创建的“ChatGPT”快捷方式；
; 同名的其他快捷方式（例如官方快捷方式）不受影响。然后才删除文件。
; RunOnceId 不沿用 1.x 的名字：覆盖升级后卸载日志里仍记着 1.x 的条目（其脚本已删除，会静默失败），
; 同名时可能只执行旧条目。
Filename: "{app}\{#AppExe}"; Parameters: "--uninstall --desktop ""{#DesktopDir}"" --start-menu ""{#ProgramsDir}"""; WorkingDir: "{app}"; Flags: runhidden waituntilterminated; RunOnceId: "UninstallMonitor2"

[Code]
const
  UninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{{#AppGuid}}_is1';

var
  InstalledVersion, InstalledDir: String;

function InitializeSetup(): Boolean;
begin
  if RegQueryStringValue(HKCU, UninstallKey, 'DisplayVersion', InstalledVersion) then
    RegQueryStringValue(HKCU, UninstallKey, 'InstallLocation', InstalledDir);
  Result := True;
end;

function SameDir(A, B: String): Boolean;
begin
  Result := CompareText(RemoveBackslashUnlessRoot(A), RemoveBackslashUnlessRoot(B)) = 0;
end;

procedure InitializeWizard();
begin
  if InstalledVersion <> '' then begin
    WizardForm.WelcomeLabel1.Caption := '升级到 {#AppVersion}';
    WizardForm.WelcomeLabel2.Caption := '已安装 ' + InstalledVersion + '：' + #13#10 + RemoveBackslashUnlessRoot(InstalledDir);
  end;
end;

function UpdateReadyMemo(Space, NewLine, MemoUserInfoInfo, MemoDirInfo, MemoTypeInfo,
  MemoComponentsInfo, MemoGroupInfo, MemoTasksInfo: String): String;
var
  Mode: String;
begin
  if InstalledVersion = '' then
    Mode := '全新安装'
  else if SameDir(WizardDirValue(), InstalledDir) then
    Mode := '覆盖升级 ' + InstalledVersion + ' → {#AppVersion}'
  else
    Mode := '安装到新目录（旧版本保留）';
  Result := Mode + NewLine + NewLine + MemoDirInfo;
  if MemoTasksInfo <> '' then
    Result := Result + NewLine + NewLine + MemoTasksInfo;
end;

{ 1.x 的监视器后台是 runtime\node.exe。它不在 [Files] 里，需要另行登记，
  CloseApplications 才会先关闭它，[InstallDelete] 才能删掉 runtime 目录。 }
procedure RegisterExtraCloseApplicationsResources();
begin
  RegisterExtraCloseApplicationsResource(False, ExpandConstant('{app}\runtime\node.exe'));
end;

{ 复制完文件后查找 Codex 并创建“ChatGPT”快捷方式（开始菜单始终创建，桌面按所选任务）。
  同名的其他快捷方式会被移到回收站。 }
procedure CurStepChanged(CurStep: TSetupStep);
var
  Desktop, Programs, Params, LogPath: String;
  ResultCode: Integer;
begin
  if CurStep <> ssPostInstall then exit;
  Desktop := ExpandConstant('{#DesktopDir}');
  Programs := ExpandConstant('{#ProgramsDir}');
  LogPath := ExpandConstant('{localappdata}\CodexUsageMonitor\setup.log');
  Params := '--install --start-menu "' + Programs + '"';
  if WizardIsTaskSelected('desktopicon') then
    Params := Params + ' --desktop "' + Desktop + '"';
  WizardForm.StatusLabel.Caption := '正在创建快捷方式...';
  if not Exec(ExpandConstant('{app}\{#AppExe}'), Params, ExpandConstant('{app}'),
    SW_HIDE, ewWaitUntilTerminated, ResultCode) then
    ResultCode := -1;
  if ResultCode = 3 then
    SuppressibleMsgBox('未找到 Codex，请先安装官方 Codex。', mbInformation, MB_OK, IDOK)
  else if ResultCode <> 0 then
    SuppressibleMsgBox('创建快捷方式失败（代码 ' + IntToStr(ResultCode) + '），详见：' + #13#10 + LogPath, mbError, MB_OK, IDOK);
end;

[Messages]
; ---------------------------------------------------------------------------
; 简体中文界面文字（Inno Setup 官方未内置简体中文，此处覆盖向导中会出现的文字）
; ---------------------------------------------------------------------------
SetupAppTitle=安装
SetupWindowTitle=安装 - %1
UninstallAppTitle=卸载
UninstallAppFullTitle=%1 卸载
InformationTitle=信息
ConfirmTitle=确认
ErrorTitle=错误
SetupLdrStartupMessage=现在将安装 %1。是否继续？
LdrCannotCreateTemp=无法创建临时文件，安装已中止
LdrCannotExecTemp=无法运行临时目录中的文件，安装已中止
SetupAlreadyRunning=安装程序已经在运行。
WindowsVersionNotSupported=此程序不支持你电脑上的 Windows 版本。
OnlyOnTheseArchitectures=此程序只能安装在以下处理器架构的 Windows 上：%n%n%1
AdminPrivilegesRequired=安装此程序需要管理员权限。
PowerUserPrivilegesRequired=安装此程序需要管理员或 Power Users 组成员权限。
SetupAppRunningError=安装程序检测到 %1 正在运行。%n%n请先关闭它，然后单击“确定”继续，或单击“取消”退出。
UninstallAppRunningError=卸载程序检测到 %1 正在运行。%n%n请先关闭它，然后单击“确定”继续，或单击“取消”退出。
ErrorInternal2=内部错误：%1
ErrorFunctionFailedNoCode=%1 失败
ErrorFunctionFailed=%1 失败；代码 %2
ErrorFunctionFailedWithMessage=%1 失败；代码 %2。%n%3
ErrorExecutingProgram=无法运行文件：%n%1
ExitSetupTitle=退出安装
ExitSetupMessage=安装尚未完成。如果现在退出，程序将不会被安装。%n%n你可以以后再运行安装程序完成安装。%n%n确定要退出安装吗？
AboutSetupMenuItem=关于安装程序(&A)...
AboutSetupTitle=关于安装程序
ButtonBack=< 上一步(&B)
ButtonNext=下一步(&N) >
ButtonInstall=安装(&I)
ButtonOK=确定
ButtonCancel=取消
ButtonYes=是(&Y)
ButtonYesToAll=全部是(&A)
ButtonNo=否(&N)
ButtonNoToAll=全部否(&O)
ButtonFinish=完成(&F)
ButtonBrowse=浏览(&B)...
ButtonWizardBrowse=浏览(&R)...
ButtonNewFolder=新建文件夹(&M)
SelectLanguageTitle=选择安装语言
SelectLanguageLabel=选择安装时使用的语言。
ClickNext=单击“下一步”继续。
BrowseDialogTitle=浏览文件夹
BrowseDialogLabel=在下面的列表中选择一个文件夹，然后单击“确定”。
NewFolderName=新建文件夹
WelcomeLabel1=安装 [name]
WelcomeLabel2=在 Codex 输入框旁显示上下文与 Token 用量。
WizardSelectDir=选择安装位置
SelectDirDesc=选择要安装到的文件夹。
SelectDirLabel3=
SelectDirBrowseLabel=可单击“浏览”更换位置。
DiskSpaceGBLabel=至少需要 [gb] GB 的可用磁盘空间。
DiskSpaceMBLabel=至少需要 [mb] MB 的可用磁盘空间。
CannotInstallToNetworkDrive=无法安装到网络驱动器。
CannotInstallToUNCPath=无法安装到 UNC 路径。
InvalidPath=请输入带盘符的完整路径，例如：%n%nC:\APP%n%n或如下格式的 UNC 路径：%n%n\\server\share
InvalidDrive=所选的驱动器或 UNC 共享不存在或无法访问，请重新选择。
DiskSpaceWarningTitle=磁盘空间不足
DiskSpaceWarning=安装至少需要 %1 KB 的可用空间，但所选驱动器只有 %2 KB 可用。%n%n仍要继续吗？
DirNameTooLong=文件夹名称或路径太长。
InvalidDirName=文件夹名称无效。
BadDirName32=文件夹名称不能包含以下字符：%n%n%1
DirExistsTitle=文件夹已存在
DirExists=文件夹：%n%n%1%n%n已经存在。仍要安装到该文件夹吗？
DirDoesntExistTitle=文件夹不存在
DirDoesntExist=文件夹：%n%n%1%n%n不存在。要创建该文件夹吗？
WizardSelectTasks=选择附加任务
SelectTasksDesc=开始菜单中会创建“ChatGPT”快捷方式。
SelectTasksLabel2=
WizardReady=准备安装
ReadyLabel1=
ReadyLabel2a=单击“安装”开始。
ReadyLabel2b=单击“安装”开始。
ReadyMemoUserInfo=用户信息：
ReadyMemoDir=安装位置：
ReadyMemoType=安装类型：
ReadyMemoComponents=选择的组件：
ReadyMemoGroup=开始菜单文件夹：
ReadyMemoTasks=附加任务：
WizardPreparing=正在准备安装
PreparingDesc=安装程序正在准备在你的电脑上安装 [name]。
PreviousInstallNotCompleted=上一个程序的安装或卸载尚未完成，需要重启电脑才能完成。%n%n重启后请再次运行安装程序。
CannotContinue=安装无法继续。请单击“取消”退出。
ApplicationsFound=以下程序正在使用需要更新的文件。建议允许安装程序自动关闭这些程序。
ApplicationsFound2=以下程序正在使用需要更新的文件。建议允许安装程序自动关闭这些程序。安装完成后，安装程序会尝试重新启动它们。
CloseApplications=自动关闭这些程序(&A)
DontCloseApplications=不要关闭这些程序(&D)
ErrorCloseApplications=安装程序无法自动关闭所有程序。建议先关闭正在使用相关文件的程序，然后再继续。
PrepareToInstallNeedsRestart=安装程序需要重启电脑。重启后请再次运行安装程序完成 [name] 的安装。%n%n要现在重启吗？
WizardInstalling=正在安装
InstallingLabel=请稍候。
FinishedHeadingLabel=安装完成
FinishedLabelNoIcons=已安装 [name]。
FinishedLabel=请通过“ChatGPT”快捷方式启动 Codex（如已打开，请先退出）。
ClickFinish=单击“完成”退出安装程序。
FinishedRestartLabel=要完成 [name] 的安装，需要重启电脑。要现在重启吗？
FinishedRestartMessage=要完成 [name] 的安装，需要重启电脑。%n%n要现在重启吗？
ShowReadmeCheck=是，查看自述文件
YesRadio=是，立即重启电脑(&Y)
NoRadio=否，稍后重启(&N)
RunEntryExec=运行 %1
RunEntryShellExec=查看 %1
StatusClosingApplications=正在关闭程序...
StatusCreateDirs=正在创建文件夹...
StatusExtractFiles=正在解压文件...
StatusCreateIcons=正在创建快捷方式...
StatusCreateIniEntries=正在写入 INI 项...
StatusCreateRegistryEntries=正在写入注册表...
StatusRegisterFiles=正在注册文件...
StatusSavingUninstall=正在保存卸载信息...
StatusRunProgram=正在完成安装...
StatusRestartingApplications=正在重新启动程序...
StatusRollback=正在撤销更改...
ErrorInternal=内部错误：%1
ErrorCreatingDir=无法创建文件夹“%1”
ErrorTooManyFilesInDir=无法在文件夹“%1”中创建文件，因为其中的文件太多
ExistingFileReadOnly2=无法替换已有的文件，因为它是只读的。
ExistingFileReadOnlyRetry=去掉只读属性并重试(&R)
ExistingFileReadOnlyKeepExisting=保留已有的文件(&K)
ErrorReadingExistingDest=读取已有文件时出错：
FileExistsSelectAction=选择操作
FileExists2=文件已经存在。
FileExistsOverwriteExisting=覆盖已有的文件(&O)
FileExistsKeepExisting=保留已有的文件(&K)
FileExistsOverwriteOrKeepAll=以后的冲突都这样处理(&D)
ExistingFileNewerSelectAction=选择操作
ExistingFileNewer2=已有的文件比安装程序要安装的文件更新。
ExistingFileNewerOverwriteExisting=覆盖已有的文件(&O)
ExistingFileNewerKeepExisting=保留已有的文件（推荐）(&K)
ExistingFileNewerOverwriteOrKeepAll=以后的冲突都这样处理(&D)
ErrorChangingAttr=更改已有文件的属性时出错：
ErrorCreatingTemp=在目标文件夹中创建文件时出错：
ErrorReadingSource=读取源文件时出错：
ErrorCopying=复制文件时出错：
ErrorReplacingExistingFile=替换已有文件时出错：
ErrorRestartReplace=重启后替换失败：
ErrorRenamingTemp=重命名目标文件夹中的文件时出错：
ErrorRegisterServer=无法注册 DLL/OCX：%1
ErrorRegSvr32Failed=RegSvr32 失败，退出代码 %1
ErrorRegisterTypeLib=无法注册类型库：%1
ErrorOpeningReadme=打开自述文件时出错。
ErrorRestartingComputer=安装程序无法重启电脑，请手动重启。
UninstallNotFound=文件“%1”不存在，无法卸载。
UninstallOpenError=无法打开文件“%1”，无法卸载
UninstallUnsupportedVer=此版本的卸载程序无法识别卸载日志“%1”的格式，无法卸载
UninstallUnknownEntry=卸载日志中有未知条目（%1）
ConfirmUninstall=确定卸载 %1 吗？配色与布局设置会保留。
UninstallOnlyOnWin64=此程序只能在 64 位 Windows 上卸载。
OnlyAdminCanUninstall=只有管理员才能卸载此程序。
UninstallStatusLabel=正在从你的电脑中移除 %1，请稍候。
UninstalledAll=已成功从你的电脑中移除 %1。
UninstalledMost=%1 卸载完成。%n%n部分项目无法移除，可以手动删除。
UninstalledAndNeedsRestart=要完成 %1 的卸载，需要重启电脑。%n%n要现在重启吗？
UninstallDataCorrupted=文件“%1”已损坏，无法卸载
WizardUninstalling=卸载状态
StatusUninstalling=正在卸载 %1...
AbortRetryIgnoreSelectAction=选择操作
AbortRetryIgnoreRetry=重试(&T)
AbortRetryIgnoreIgnore=忽略错误并继续(&I)
AbortRetryIgnoreCancel=取消安装
SetupAborted=安装未完成。%n%n请解决问题后重新运行安装程序。
EntryAbortRetryIgnore=单击“重试”再试一次，单击“忽略”继续，或单击“取消”退出安装。
FileAbortRetryIgnoreSkipNotRecommended=跳过此文件（不推荐）(&S)
FileAbortRetryIgnoreIgnoreNotRecommended=忽略错误并继续（不推荐）(&I)
SourceIsCorrupted=源文件已损坏
SourceDoesntExist=源文件“%1”不存在

[CustomMessages]
NameAndVersion=%1 版本 %2
AdditionalIcons=附加快捷方式：
CreateDesktopIcon=创建桌面快捷方式(&D)
LaunchProgram=运行 %1
UninstallProgram=卸载 %1
