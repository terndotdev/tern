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

[Files]
Source: "{#BundleDir}\tern.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\tern-server.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\bridge\*"; DestDir: "{app}\bridge"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#BundleDir}\licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{userprograms}\tern"; Filename: "{app}\tern.exe"; WorkingDir: "{app}"; AppUserModelID: "{#AppIdentifier}"

[Code]
const
  InvalidAttributes = $FFFFFFFF;
  ReparsePoint = $400;
  DirectoryAttribute = $10;
  GenericWrite = $40000000;
  ShareReadWriteDelete = 7;
  OpenExisting = 3;

function FileAttributes(Path: String): Cardinal;
  external 'GetFileAttributesW@kernel32.dll stdcall';
function OpenFile(Path: String; Access, Share: LongWord; Security: NativeUInt;
  Creation, Flags: LongWord; Template: NativeUInt): NativeInt;
  external 'CreateFileW@kernel32.dll stdcall';
function CloseHandle(Handle: NativeInt): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';

function ExpectedDir: String;
begin
  Result := ExpandConstant('{localappdata}\Programs\tern');
end;

function IsReparsePoint(Attributes: Cardinal): Boolean;
begin
  Result := (Attributes <> InvalidAttributes) and ((Attributes and ReparsePoint) <> 0);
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
     IsReparsePoint(FileAttributes(ExpandConstant('{userprograms}\tern.lnk'))) or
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
  if not (CanReplace('tern.exe') and CanReplace('tern-server.exe')) then
    Result := 'Close tern and its local server, then try again.';
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  PreviousDir: String;
begin
  Result := UnsafeLocation;
  if Result <> '' then
    exit;

  if DirExists(ExpectedDir) then
  begin
    if not RegQueryStringValue(HKCU64, 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{#AppIdentifier}_is1',
      'InstallLocation', PreviousDir) or (CompareText(RemoveBackslashUnlessRoot(PreviousDir), ExpectedDir) <> 0) then
    begin
      Result := 'A folder already exists at ' + ExpectedDir + '. Move it aside before installing tern.';
      exit;
    end;
  end;
  Result := BusyPrograms;
end;

function InitializeUninstall: Boolean;
var
  Problem: String;
begin
  Problem := UnsafeLocation;
  if Problem = '' then
    Problem := BusyPrograms;
  Result := Problem = '';
  if not Result then
    SuppressibleMsgBox(Problem, mbError, MB_OK, IDOK);
end;
