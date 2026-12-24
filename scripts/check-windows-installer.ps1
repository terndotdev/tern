# Only on a disposable Windows CI runner, after bundle-windows.sh.
$ErrorActionPreference = 'Stop'
$work = $env:RUNNER_TEMP
$bundle = Join-Path $work 'tern-windows-x86_64'
$compiler = Join-Path $work 'inno'
$setup = Join-Path $work 'innosetup-7.1.1-x64.exe'
$url = 'https://github.com/jrsoftware/issrc/releases/download/is-7_1_1/innosetup-7.1.1-x64.exe'
Invoke-WebRequest -Uri $url -OutFile $setup -TimeoutSec 120
if ((Get-FileHash $setup).Hash -ne '8a5a6711c3766a6e5fb74f280ba0e3551e719ce94538d901fdbd1f8f9920b3f0') {
    throw 'Inno Setup 7.1.1 does not match its pinned SHA-256.'
}
$argsInno = '/CURRENTUSER', '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-', "/DIR=`"$compiler`""
$process = Start-Process -FilePath $setup -ArgumentList $argsInno -PassThru
if (!$process.WaitForExit(120000) -or $process.ExitCode -ne 0) {
    throw 'Could not install the Inno Setup compiler.'
}

# Build the app once. Only the installer version differs for the upgrade test.
$old = Join-Path $work 'baseline'
$current = Join-Path $work 'windows-installer'
$iscc = Join-Path $compiler 'ISCC.exe'
python scripts/package-windows.py $bundle $old --iscc $iscc --test-baseline
if ($LASTEXITCODE) { exit $LASTEXITCODE }
python scripts/package-windows.py $bundle $current --iscc $iscc
if ($LASTEXITCODE) { exit $LASTEXITCODE }
Copy-Item scripts/install-windows.ps1 $old
Copy-Item scripts/install-windows.ps1 $current
python scripts/smoke-windows-installer.py --disposable-profile `
    --old-installer "$old/tern-windows-x86_64.exe" --old-bundle $bundle `
    --installer "$current/tern-windows-x86_64.exe" --bundle $bundle `
    --logs "$work/installer-logs" --check-script --iscc $iscc
exit $LASTEXITCODE
