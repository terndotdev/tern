# This runs only after the user confirmed the restart and saved their work.
# Setup itself checks again that neither executable is running.
function Wait-Parent {
    try {
        $parent = [Diagnostics.Process]::GetProcessById([int]$env:TERN_UPDATE_PARENT)
    } catch [ArgumentException] {
        return $true # Already exited before PowerShell started.
    }
    try {
        $null = $parent.Handle # Keep the process handle through the exit code check.
        return $parent.WaitForExit(60000) -and $parent.ExitCode -eq 0
    } finally {
        $parent.Dispose()
    }
}

function Wait-Unlocked($folder, $limit) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        try {
            foreach ($name in 'tern.exe', 'tern-server.exe') {
                $file = [IO.File]::Open([IO.Path]::Combine($folder, $name), 'Open', 'Write',
                    [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete)
                $file.Dispose()
            }
            return $true
        } catch [IO.IOException] {
        } catch [UnauthorizedAccessException] {
        }
        [Threading.Thread]::Sleep(100)
    } while ($timer.ElapsedMilliseconds -lt $limit)
    return $false
}

function Start-Program($path, $options, $directory) {
    $info = [Diagnostics.ProcessStartInfo]::new($path, $options)
    $info.UseShellExecute = $false
    $info.WorkingDirectory = $directory
    foreach ($name in 'PARENT', 'FOLDER', 'CURRENT', 'VERSION', 'SIZE', 'SHA256') {
        $info.EnvironmentVariables.Remove("TERN_UPDATE_$name")
    }
    return [Diagnostics.Process]::Start($info)
}

function Get-ProductVersion($path) {
    return [Diagnostics.FileVersionInfo]::GetVersionInfo($path).ProductVersion
}

function Invoke-Setup($path, $version, $size, $digest) {
    # FileShare.Read excludes writers and deletion through Setup's last read.
    # The helper's working directory pins the downloads directory on Windows.
    try {
        if (!(Test-PlainPath $path)) { return 'changed' }
        $file = [IO.File]::OpenRead($path)
    } catch [IO.FileNotFoundException] {
        return 'changed'
    }
    try {
        $sha = [Security.Cryptography.SHA256]::Create()
        try {
            if ($file.Length -ne $size -or
                [BitConverter]::ToString($sha.ComputeHash($file)).Replace('-', '') -ne $digest) {
                return 'changed'
            }
        } finally {
            $sha.Dispose()
        }
        # Inno pads the textual ProductVersion (AppVersion) with ASCII spaces.
        $product = Get-ProductVersion $path
        if (!$product -or
            ![string]::Equals($product.TrimEnd([char]' '), $version, [StringComparison]::Ordinal) -or
            !(Test-PlainPath $path)) {
            return 'changed'
        }

        $setup = Start-Program $path '/SP- /VERYSILENT /SUPPRESSMSGBOXES /NORESTART' ([Environment]::SystemDirectory)
        try {
            # Do not terminate a transaction or reopen tern over a live Setup.
            if (!$setup.WaitForExit(600000)) { return 'timeout' }
            switch ($setup.ExitCode) {
                0 { return "installed $version" }
                2 { return 'cancelled' }
                5 { return 'cancelled' }
                10 { return 'incomplete' }
                default { return 'failed' }
            }
        } finally {
            $setup.Dispose()
        }
    } finally {
        $file.Dispose()
    }
}

function Write-Result($text) {
    $bytes = [Text.Encoding]::ASCII.GetBytes($text)
    $output = [Console]::OpenStandardOutput()
    $output.Write($bytes, 0, $bytes.Length)
    $output.Flush()
}

function Invoke-Update {
    if (!(Wait-Parent)) { Write-Result 'busy'; return }
    if (!(Test-Installation)) { Write-Result 'failed'; return }
    $folder = $env:TERN_UPDATE_FOLDER
    $version = $env:TERN_UPDATE_VERSION
    $cache = [IO.Path]::Combine($env:LOCALAPPDATA, 'tern\updates')
    $path = [IO.Path]::Combine($cache, "tern-$version.exe")
    $result = 'failed'
    try {
        if (!(Wait-Unlocked $folder 30000)) {
            $result = 'busy'
        } elseif ((Test-PlainPath $cache) -and (Test-Registration $folder $env:TERN_UPDATE_CURRENT)) {
            # Start PowerShell in System32. Pin the cache only for the verified
            # launch, after checking that it has no redirected components.
            [Environment]::CurrentDirectory = $cache
            $result = Invoke-Setup $path $version ([long]$env:TERN_UPDATE_SIZE) $env:TERN_UPDATE_SHA256
            if ($result -eq "installed $version" -and !(Test-Registration $folder $version)) {
                $result = 'unconfirmed'
            }
        }
    } catch {
        $result = 'failed'
    }
    [Environment]::CurrentDirectory = [Environment]::SystemDirectory
    Write-Result $result
    if ($result -ne 'timeout' -and (Test-PlainPath "$folder\tern.exe")) {
        $app = Start-Program "$folder\tern.exe" '' $folder
        $app.Dispose()
    }
}
