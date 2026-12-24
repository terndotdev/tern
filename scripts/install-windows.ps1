# Run beside the downloaded installer. Supply its SHA-256 from the verified
# SHA256SUMS-windows file for this release. See docs/windows-installer.md.
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidatePattern('\A[0-9a-fA-F]{64}\z')]
    [string] $Sha256,
    [switch] $Silent
)

$ErrorActionPreference = 'Stop'
$installer = Join-Path $PSScriptRoot 'tern-windows-x86_64.exe'
# Keep the file open without write or delete sharing through launch.
$stream = [IO.File]::OpenRead($installer)
try {
    if ((Get-FileHash -InputStream $stream -Algorithm SHA256).Hash -ne $Sha256) {
        throw 'The installer does not match the expected SHA-256.'
    }
    $options = @('/NORESTART')
    if ($Silent) {
        $options += '/VERYSILENT', '/SUPPRESSMSGBOXES', '/SP-'
    }
    $setup = Start-Process -FilePath $installer -ArgumentList $options -PassThru
    if (!$setup.WaitForExit(600000)) {
        throw 'Setup has not finished after ten minutes. Check it before retrying.'
    }
    exit $setup.ExitCode
} finally {
    $stream.Dispose()
}
