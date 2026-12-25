# Embedded in tern, never loaded from the download directory.
$ErrorActionPreference = 'Stop'

function Test-PlainPath($path) {
    while ($path) {
        if ([IO.File]::GetAttributes($path) -band [IO.FileAttributes]::ReparsePoint) {
            return $false
        }
        $path = [IO.Path]::GetDirectoryName($path)
    }
    return $true
}

function Test-Registration($folder, $version) {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey(
        'Software\Microsoft\Windows\CurrentVersion\Uninstall\dev.tern.tern_is1')
    if (!$key) { return $false }
    try {
        return ([string]$key.GetValue('InstallLocation')).TrimEnd('\') -eq $folder -and
            $key.GetValue('DisplayVersion') -ceq $version
    } finally {
        $key.Dispose()
    }
}

function Test-Installation {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        return $false
    }
    $local = [Environment]::GetFolderPath('LocalApplicationData')
    $folder = [IO.Path]::Combine($local, 'Programs\tern')
    return [Environment]::Is64BitProcess -and $local -eq $env:LOCALAPPDATA -and
        $folder -eq $env:TERN_UPDATE_FOLDER -and
        (Test-PlainPath "$folder\tern.exe") -and (Test-PlainPath "$folder\tern-server.exe") -and
        (Test-Registration $folder $env:TERN_UPDATE_CURRENT)
}
