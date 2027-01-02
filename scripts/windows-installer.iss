; Compiled by package-windows.py from the output of bundle-windows.sh.
#define BundleDir GetEnv("TERN_INSTALLER_BUNDLE")
#define Version GetEnv("TERN_INSTALLER_VERSION")
#define AppIdentifier "dev.tern.tern"

[Setup]
AppId={#AppIdentifier}
AppName=tern
AppVersion={#Version}
AppPublisher=tern
DefaultDirName={localappdata}\Programs\tern
DisableDirPage=yes
UsePreviousAppDir=no
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
SetupArchitecture=x64
ArchitecturesAllowed=x64os
MinVersion=10.0.22000
SetupMutex={#AppIdentifier}.setup
CloseApplications=no
RestartApplications=no
UninstallDisplayIcon={app}\tern.exe
SetupIconFile=..\crates\app\windows\tern.ico
OutputBaseFilename=tern-windows-x86_64
Compression=lzma2
SolidCompression=yes

[InstallDelete]
; The names under web\dist\assets change with each build, so an upgrade would pile up the old ones.
Type: filesandordirs; Name: "{app}\web"

[Files]
Source: "{#BundleDir}\tern.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\tern-server.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\tern-tailnet.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\bridge\*"; DestDir: "{app}\bridge"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#BundleDir}\licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#BundleDir}\web\*"; DestDir: "{app}\web"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{tmp}\tern"; Filename: "{app}\tern.exe"; WorkingDir: "{app}"; AppUserModelID: "{#AppIdentifier}"; Flags: uninsneveruninstall

[Code]
const
  InvalidAttributes = $FFFFFFFF;
  ReparsePoint = $400;
  DirectoryAttribute = $10;
  GenericWrite = $40000000;
  DeleteAccess = $10000;
  CreateNew = 1;
  FileDispositionInfo = 4;
  ShareReadWriteDelete = 7;
  OpenExisting = 3;
  UninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{#AppIdentifier}_is1';
  RecoveryKey = 'Software\{#AppIdentifier}.setup';
  OwnershipError = 'The Start menu shortcut ownership could not be saved. Run Setup again to retry.';
  ShortcutCreateError = 'The Start menu shortcut could not be created. Run Setup again to retry.';
  NodeDownload = 'https://nodejs.org/en/download';

var
  LegacyShortcutLog: Cardinal;
  ShortcutHash: String;
  ShortcutError: String;

function FileAttributes(Path: String): Cardinal;
  external 'GetFileAttributesW@kernel32.dll stdcall';
function OpenFile(Path: String; Access, Share: LongWord; Security: NativeUInt;
  Creation, Flags: LongWord; Template: NativeUInt): NativeInt;
  external 'CreateFileW@kernel32.dll stdcall';
function CloseHandle(Handle: NativeInt): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';
function WriteFile(Handle: NativeInt; Data: AnsiString; Size: Cardinal;
  var Written: Cardinal; Overlapped: NativeUInt): Boolean;
  external 'WriteFile@kernel32.dll stdcall';
function SetFileInformationByHandle(Handle: NativeInt; InfoClass: Cardinal;
  var DeleteOnClose: Byte; Size: Cardinal): Boolean;
  external 'SetFileInformationByHandle@kernel32.dll stdcall';

function ExpectedDir: String;
begin
  Result := ExpandConstant('{localappdata}\Programs\tern');
end;

function IsReparsePoint(Attributes: Cardinal): Boolean;
begin
  Result := (Attributes <> InvalidAttributes) and ((Attributes and ReparsePoint) <> 0);
end;

function ShortcutPath: String;
begin
  Result := ExpandConstant('{userprograms}\tern.lnk');
end;

function InstalledHere: Boolean;
var
  PreviousDir: String;
begin
  Result := RegQueryStringValue(HKCU64, UninstallKey, 'InstallLocation', PreviousDir) and
    (CompareText(RemoveBackslashUnlessRoot(PreviousDir), ExpectedDir) = 0);
end;

function RecoveryRecord(Hash: String): String;
begin
  Result := ExpectedDir + '|' + ShortcutPath + '|' + Hash;
end;

function ReadOwnership(var Hash: String): Boolean;
var
  Attributes: Cardinal;
  Actual, Stored: String;
begin
  Result := True;
  Hash := '';
  if not InstalledHere then
    exit;
  Attributes := FileAttributes(ShortcutPath);
  if (Attributes = InvalidAttributes) or ((Attributes and (ReparsePoint or DirectoryAttribute)) <> 0) then
    exit;
  try
    Actual := GetSHA256OfFile(ShortcutPath);
  except
    // A temporarily unreadable file must not lose its ownership on upgrade.
    Log('Cannot read the shortcut: ' + GetExceptionMessage);
    Result := False;
    exit;
  end;
  // An explicit empty hash means Setup did not create this shortcut.
  if RegQueryStringValue(HKCU64, UninstallKey, 'ShortcutHash', Stored) then
  begin
    if Stored = Actual then
      Hash := Actual;
  end
  else if RegQueryStringValue(HKCU64, RecoveryKey, 'PreviousShortcut', Stored) and
          (Stored = RecoveryRecord(Actual)) then
    Hash := Actual;
end;

function ClearRecovery: Boolean;
begin
  Result := not RegValueExists(HKCU64, RecoveryKey, 'PreviousShortcut') or
    RegDeleteValue(HKCU64, RecoveryKey, 'PreviousShortcut');
  if Result then
    RegDeleteKeyIfEmpty(HKCU64, RecoveryKey);
end;

procedure SaveOwnership;
begin
  if not RegWriteStringValue(HKCU64, UninstallKey, 'ShortcutHash', ShortcutHash) then
    RaiseException(OwnershipError);
  if not ClearRecovery then
    Log('Could not clear the previous shortcut record.');
end;

procedure PublishShortcut;
var
  Data: AnsiString;
  Handle: NativeInt;
  Written: Cardinal;
  DeleteOnClose: Byte;
begin
  // A retry after a missing shortcut must not mistake this install for a legacy one.
  if not RegWriteDWordValue(HKCU64, UninstallKey, 'LegacyShortcutLog', LegacyShortcutLog) then
    RaiseException(OwnershipError);

  if FileAttributes(ShortcutPath) <> InvalidAttributes then
  begin
    SaveOwnership;
    exit;
  end;

  if not LoadStringFromFile(ExpandConstant('{tmp}\tern.lnk'), Data) or (Length(Data) = 0) then
    RaiseException(ShortcutCreateError);

  // Reserve a new file exclusively. Never adopt a link that won the race.
  Handle := OpenFile(ShortcutPath, GenericWrite or DeleteAccess, 0, 0, CreateNew, 0, 0);
  if Handle = -1 then
  begin
    if FileAttributes(ShortcutPath) = InvalidAttributes then
      RaiseException(ShortcutCreateError);
    ShortcutHash := '';
    SaveOwnership;
    exit;
  end;
  try
    try
      if not WriteFile(Handle, Data, Length(Data), Written, 0) or (Written <> Length(Data)) then
        RaiseException(ShortcutCreateError);
      ShortcutHash := GetSHA256OfString(Data);
      SaveOwnership;
    except
      // Roll back this handle only. Closing it first could delete a user's replacement.
      DeleteOnClose := 1;
      if not SetFileInformationByHandle(Handle, FileDispositionInfo, DeleteOnClose, 1) then
        RaiseException('Could not roll back the Start menu shortcut. Rename it before retrying Setup.');
      RaiseException(GetExceptionMessage);
    end;
  finally
    CloseHandle(Handle);
  end;
end;

function ContainsLink(Dir: String): Boolean;
var
  Entry: TFindRec;
  Child: String;
begin
  Result := True;
  if FindFirst(AddBackslash(Dir) + '*', Entry) then
  begin
    try
      repeat
        if (Entry.Name <> '.') and (Entry.Name <> '..') then
        begin
          if IsReparsePoint(Entry.Attributes) then
            exit;
          Child := AddBackslash(Dir) + Entry.Name;
          if ((Entry.Attributes and DirectoryAttribute) <> 0) and ContainsLink(Child) then
            exit;
        end;
      until not FindNext(Entry);
    finally
      FindClose(Entry);
    end;
    Result := False;
  end;
end;

function UnsafeLocation: String;
var
  Dir: String;
  Attributes: Cardinal;
begin
  Dir := ExpectedDir;
  Result := 'tern can only be installed or removed at ' + Dir + '.';
  if CompareText(ExpandConstant('{app}'), Dir) <> 0 then
    exit;

  Result := 'The tern installation path contains a link or an unreadable folder. Restore the original folders and try again.';
  Attributes := FileAttributes(Dir);
  if IsReparsePoint(FileAttributes(ExtractFileDir(Dir))) or
     IsReparsePoint(FileAttributes(ExpandConstant('{localappdata}'))) or
     IsReparsePoint(Attributes) then
    exit;
  if (Attributes <> InvalidAttributes) and ContainsLink(Dir) then
    exit;

  Result := '';
end;

function CanReplace(Name: String): Boolean;
var
  Path: String;
  Handle: NativeInt;
begin
  Path := AddBackslash(ExpectedDir) + Name;
  Result := not FileExists(Path);
  if not Result then
  begin
    Handle := OpenFile(Path, GenericWrite, ShareReadWriteDelete, 0, OpenExisting, 0, 0);
    Result := Handle <> -1;
    if Result then
      CloseHandle(Handle);
  end;
end;

function BusyPrograms: String;
begin
  Result := '';
  if not (CanReplace('tern.exe') and CanReplace('tern-server.exe') and CanReplace('tern-tailnet.exe')) then
    Result := 'Close tern and its local server, then try again.';
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Installed: Boolean;
begin
  Result := UnsafeLocation;
  if Result <> '' then
    exit;

  Installed := InstalledHere;
  if DirExists(ExpectedDir) and not Installed then
  begin
    Result := 'A folder already exists at ' + ExpectedDir + '. Move it aside before installing tern.';
    exit;
  end;
  if not Installed and (FileAttributes(ShortcutPath) <> InvalidAttributes) then
  begin
    Result := 'The Start menu shortcut already exists at ' + ShortcutPath + '. Rename it before installing tern.';
    exit;
  end;
  Result := BusyPrograms;
  if Result <> '' then
    exit;
  LegacyShortcutLog := 0;
  ShortcutHash := '';
  if Installed then
  begin
    if not RegQueryDWordValue(HKCU64, UninstallKey, 'LegacyShortcutLog', LegacyShortcutLog) then
      LegacyShortcutLog := 1;
    if not ReadOwnership(ShortcutHash) then
    begin
      Result := 'The Start menu shortcut could not be read. Close other programs and retry the upgrade.';
      exit;
    end;
  end;

  // Inno replaces the uninstall key during upgrade. Preserve proof of
  // ownership before it can do so, or stop with the old install intact.
  if ShortcutHash <> '' then
  begin
    if not RegWriteStringValue(HKCU64, RecoveryKey, 'PreviousShortcut', RecoveryRecord(ShortcutHash)) then
      Result := 'Could not preserve the Start menu shortcut ownership. Retry the upgrade.';
  end
  else if not ClearRecovery then
    Result := 'Could not clear the previous shortcut record. Retry Setup.';
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    // Setup has committed the install. An exception here alone still exits with success.
    try
      PublishShortcut;
    except
      ShortcutError := GetExceptionMessage;
      Log(ShortcutError);
    end;
  end;
end;

function GetCustomSetupExitCode: Integer;
begin
  Result := 0;
  if ShortcutError <> '' then
    Result := 10;
end;

function DriveType(Root: String): Cardinal;
  external 'GetDriveTypeW@kernel32.dll stdcall';

// Do not search the working directory or wait on network drives at Finish.
function LocalFolder(Dir: String): Boolean;
begin
  Result := (Length(Dir) >= 3) and (Dir[2] = ':') and
    ((Dir[3] = '\') or (Dir[3] = '/')) and
    not PathHasInvalidCharacters(Dir, True) and
    (DriveType(Copy(Dir, 1, 2) + '\') = 3); // DRIVE_FIXED
end;

function NodeIn(Dir: String; Extensions: TArrayOfString): String;
var
  I: Integer;
  Ext, Path: String;
begin
  Result := '';
  if not LocalFolder(Dir) then
    exit;
  for I := 0 to GetArrayLength(Extensions) - 1 do
  begin
    Ext := Extensions[I];
    if (Ext = '.com') or (Ext = '.exe') or (Ext = '.bat') or (Ext = '.cmd') then
    begin
      Path := AddBackslash(Dir) + 'node' + Ext;
      if FileExists(Path) then
      begin
        Result := Path;
        exit;
      end;
    end;
  end;
end;

// Like tern-connections' node::candidates, try only the newest version per manager.
// Inside is where a version's folder holds Node.
function ManagedNode(Dir, Inside: String): String;
var
  Entry: TFindRec;
  Name, Latest: String;
  Version, Best: Int64;
begin
  Result := '';
  if not LocalFolder(Dir) or not FindFirst(AddBackslash(Dir) + '*', Entry) then
    exit;
  try
    Latest := '';
    Best := 0;
    repeat
      Name := Entry.Name;
      if Copy(Name, 1, 1) = 'v' then
        Delete(Name, 1, 1);
      if (GetArrayLength(StringSplit(Name, ['.'], stAll)) >= 3) and
         StrToVersion(Name, Version) and (ComparePackedVersion(Version, Best) > 0) then
      begin
        Latest := Entry.Name;
        Best := Version;
      end;
    until not FindNext(Entry);
  finally
    FindClose(Entry);
  end;
  if Latest <> '' then
    Result := NodeIn(AddBackslash(Dir) + Latest + Inside, ['.exe']);
end;

function RunsLocalServer(Version: Int64): Boolean;
begin
  Result := ComparePackedVersion(Version, PackVersionComponents(18, 14, 0, 0)) >= 0;
end;

// Like node::fnm_nodes, try fnm's default version first, unless it is too old.
function FnmNode(Dir: String): String;
var
  Version: Int64;
begin
  Result := NodeIn(Dir + '\aliases\default', ['.exe']);
  if (Result <> '') and GetPackedVersion(Result, Version) and not RunsLocalServer(Version) then
    Result := '';
  if Result = '' then
    Result := ManagedNode(Dir + '\node-versions', '\installation');
end;

// Leave saved settings alone. Automatic selection takes the first
// executable even if an older Node shadows a compatible one.
function AutomaticNode: String;
var
  Dirs, Extensions: TArrayOfString;
  I: Integer;
  AllowsExe: Boolean;
  Programs, Local, Roaming, Home, Fnm, PathExt: String;
begin
  PathExt := GetEnv('PATHEXT');
  if Trim(PathExt) = '' then
    PathExt := '.COM;.EXE;.BAT;.CMD';
  Extensions := StringSplit(PathExt, [';'], stExcludeEmpty);
  AllowsExe := False;
  for I := 0 to GetArrayLength(Extensions) - 1 do
  begin
    Extensions[I] := Lowercase(Trim(Extensions[I]));
    if Extensions[I] = '.exe' then
      AllowsExe := True;
  end;
  Dirs := StringSplitEx(GetEnv('PATH'), [';'], '"', stExcludeEmpty);
  for I := 0 to GetArrayLength(Dirs) - 1 do
  begin
    Result := NodeIn(RemoveQuotes(Dirs[I]), Extensions);
    if Result <> '' then
      exit;
  end;
  Result := '';
  if not AllowsExe then
    exit;
  Programs := GetEnv('ProgramFiles');
  Local := GetEnv('LOCALAPPDATA');
  Roaming := GetEnv('APPDATA');
  if Programs = '' then Programs := ExpandConstant('{commonpf64}');
  if Local = '' then Local := ExpandConstant('{localappdata}');
  if Roaming = '' then Roaming := ExpandConstant('{userappdata}');
  Home := GetEnv('HOME');
  if Home = '' then Home := GetEnv('USERPROFILE');
  Result := NodeIn(GetEnv('NVM_SYMLINK'), ['.exe']);
  if Result = '' then Result := NodeIn(Programs + '\nodejs', ['.exe']);
  if Result = '' then Result := ManagedNode(Local + '\mise\installs\node', '');
  if Result = '' then Result := ManagedNode(GetEnv('NVM_HOME'), '');
  if Result = '' then Result := ManagedNode(Local + '\nvm', '');
  if Result = '' then Result := ManagedNode(Roaming + '\nvm', '');
  if Result = '' then Result := ManagedNode(Local + '\Volta\tools\image\node', '');
  if Result <> '' then
    exit;
  Fnm := GetEnv('FNM_DIR');
  if Fnm <> '' then
    Result := FnmNode(Fnm)
  else
  begin
    Result := FnmNode(Roaming + '\fnm');
    if Result = '' then Result := FnmNode(Home + '\.fnm');
  end;
end;

function HasCompatibleNode: Boolean;
var
  Path: String;
  Version: Int64;
begin
  // Never run a program from PATH during installation. A shim or a build
  // without version information gets the same optional help as a missing Node.
  Result := False;
  try
    Path := AutomaticNode;
    Result := (Path <> '') and GetPackedVersion(Path, Version) and RunsLocalServer(Version);
  except
    Log('Could not check the Node.js version.');
  end;
end;

procedure DownloadNode(Sender: TObject; const Link: String; LinkType: TSysLinkType);
var
  ErrorCode: Integer;
begin
  if not ShellExecAsOriginalUser('open', NodeDownload, '', '', SW_SHOWNORMAL, ewNoWait, ErrorCode) then
    MsgBox('Could not open the browser. Visit ' + NodeDownload + ' to download Node.js.', mbError, MB_OK);
end;

procedure ShowNodeHelp;
var
  Download: TNewLinkLabel;
begin
  WizardForm.FinishedLabel.Caption := WizardForm.FinishedLabel.Caption + #13#10 +
    'The local server needs Node.js 18.14 or later.' + #13#10 +
    'Already installed? Select it in Settings > Local server.';
  WizardForm.AdjustLabelHeight(WizardForm.FinishedLabel);
  Download := TNewLinkLabel.Create(WizardForm);
  Download.Left := WizardForm.FinishedLabel.Left;
  Download.Top := WizardForm.FinishedLabel.Top + WizardForm.FinishedLabel.Height + ScaleY(8);
  Download.Caption := '<a id="node">Download Node.js</a>';
  Download.TabStop := True;
  Download.OnLinkClick := @DownloadNode;
  Download.Parent := WizardForm.FinishedPage;
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if (CurPageID <> wpFinished) or WizardSilent then
    exit;
  if ShortcutError <> '' then
  begin
    WizardForm.FinishedHeadingLabel.Caption := 'tern setup is incomplete';
    WizardForm.FinishedLabel.Caption := ShortcutError;
  end
  else if not WizardForm.YesRadio.Visible and not HasCompatibleNode then
    ShowNodeHelp;
end;

function InitializeUninstall: Boolean;
var
  Problem: String;
begin
  Problem := UnsafeLocation;
  if Problem = '' then
    Problem := BusyPrograms;
  if (Problem = '') and not ReadOwnership(ShortcutHash) then
    Problem := 'The Start menu shortcut could not be read. Close other programs and retry removal.';
  // An older development installer logged unconditional deletion of this path.
  if (Problem = '') and (FileAttributes(ShortcutPath) <> InvalidAttributes) and
     (not RegQueryDWordValue(HKCU64, UninstallKey, 'LegacyShortcutLog', LegacyShortcutLog) or
      (LegacyShortcutLog <> 0)) and (ShortcutHash = '') then
    Problem := 'An older installation could remove the existing Start menu shortcut. Rename ' +
      ShortcutPath + ' before uninstalling tern.';
  Result := Problem = '';
  if not Result then
    SuppressibleMsgBox(Problem, mbError, MB_OK, IDOK);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if (CurUninstallStep = usUninstall) and ReadOwnership(ShortcutHash) and
     (ShortcutHash <> '') and not DeleteFile(ShortcutPath) then
    RaiseException('The Start menu shortcut could not be removed. Try uninstalling tern again.');
  if (CurUninstallStep = usPostUninstall) and not ClearRecovery then
    Log('Could not clear the previous shortcut record.');
end;
