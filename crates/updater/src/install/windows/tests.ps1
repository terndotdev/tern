# Appended to the embedded functions in an isolated directory. No real
# registry, parent, server, executable, installation or relaunch is involved.
$folder = $env:TERN_UPDATE_FIXTURE
if (!$folder -or ![IO.Path]::IsPathRooted($folder)) { throw 'missing scratch folder' }
$path = [IO.Path]::Combine($folder, 'fixture.exe')
[IO.File]::WriteAllText($path, 'abc')
$digest = 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad'
$version = '1.20261226.0'
$script:starts = 0
function Get-ProductVersion { return $script:product }
function Start-Program($name, $options) {
    if ($name -ne $path -or $options -ne '/SP- /VERYSILENT /SUPPRESSMSGBOXES /NORESTART') {
        throw 'unexpected command'
    }
    $script:starts++
    if ([Environment]::OSVersion.Platform -eq 'Win32NT') {
        try { [IO.File]::OpenWrite($name).Dispose(); throw 'file was writable' } catch [IO.IOException] {}
        try { [IO.File]::Delete($name); throw 'file was deletable' } catch [IO.IOException] {}
    }
    $process = [PSCustomObject]@{ExitCode = $script:code}
    $process | Add-Member ScriptMethod WaitForExit { param($ms) return ($ms -eq 600000 -and $script:code -ne -1) }
    $process | Add-Member ScriptMethod Dispose {}
    return $process
}

foreach ($script:product in @($null, '', '1.20261219.1', '1.20261226.0-dev', "1.20261226.0`t", ' 1.20261226.0')) {
    if ((Invoke-Setup $path $version 3 $digest) -ne 'changed') { throw 'accepted wrong version' }
}
$script:product = "$version                                      "
if ((Invoke-Setup $path $version 4 $digest) -ne 'changed') { throw 'accepted wrong size' }
if ((Invoke-Setup $path $version 3 ('0' * 64)) -ne 'changed') { throw 'accepted wrong hash' }
if ($script:starts) { throw 'started an invalid installer' }
foreach ($item in @(@(0, "installed $version"), @(2, 'cancelled'), @(5, 'cancelled'),
    @(7, 'failed'), @(10, 'incomplete'), @(99, 'failed'), @(-1, 'timeout'))) {
    $script:code = $item[0]
    if ((Invoke-Setup $path $version 3 $digest) -ne $item[1]) { throw "exit $script:code" }
}
[IO.File]::WriteAllText($path, 'xyz')
if ((Invoke-Setup $path $version 3 $digest) -ne 'changed') { throw 'accepted replaced file' }
[IO.File]::Delete($path)
if ((Invoke-Setup $path $version 3 $digest) -ne 'changed') { throw 'accepted missing file' }

# Exercise both the unlocked and still-in-use server paths.
foreach ($name in 'tern.exe', 'tern-server.exe') {
    [IO.File]::WriteAllText([IO.Path]::Combine($folder, $name), 'fixture')
}
if (!(Wait-Unlocked $folder 1000)) { throw 'unlocked installation rejected' }
$lock = [IO.File]::Open([IO.Path]::Combine($folder, 'tern-server.exe'), 'Open', 'Read', 'None')
try {
    if (Wait-Unlocked $folder 1) { throw 'locked server accepted' }
} finally {
    $lock.Dispose()
}
function Wait-Parent { return $false }
function Write-Result($text) { $script:result = $text }
function Test-Installation { throw 'must not touch the installation' }
Invoke-Update
if ($script:result -ne 'busy' -or $script:starts -ne 7) { throw 'parent still running' }
