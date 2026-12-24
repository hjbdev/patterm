param([string]$PackageDirectory, [switch]$CheckStartRegistration, [string]$RustReleases, [switch]$CheckApp)

$ErrorActionPreference = 'Stop'

# The Rust release, from <RustReleases>\0.0.1 to 0.0.3 as
# .github/actions/test-windows-release makes them: installed over the earlier
# Electron app, then updated by hand and as the server does it. It registers
# with Windows, so it only runs on a disposable machine.
function Test-RustReleases {
    if ($env:RUNNER_ENVIRONMENT -ne 'github-hosted') { throw 'The Rust release test requires a disposable GitHub-hosted Windows runner.' }
    $port = 18798
    $fixture = Join-Path ([IO.Path]::GetTempPath()) ('patterm rust ' + [Guid]::NewGuid().ToString('N'))
    $root = Join-Path $fixture 'install with spaces'
    $menu = Join-Path $fixture 'Start menu'
    $current = Join-Path $root 'current'
    $launcher = Join-Path $root 'bin\patterm.cmd'
    $link = Join-Path $menu 'Patterm.lnk'
    $service = Join-Path $current 'target\release\patterm-service.exe'
    $earlierData = Join-Path $env:LOCALAPPDATA 'patterm-desktop\app.db'
    $earlierApp = Join-Path $root 'versions\0.8.0\electron\Patterm.exe'
    $appConfig = Join-Path $env:USERPROFILE '.config\patterm-shell\config.json'
    $sessionConfig = Join-Path $fixture 'config\patterm-shell\config.json'
    $electron = $app = $listener = $null
    $env:PATTERM_RELEASE_URL = 'https://example.invalid'
    $env:PATTERM_PORT = $port
    $env:PATTERM_DATA_DIR = Join-Path $fixture 'data'

    # The installer's own downloads and health checks both come through here.
    function Invoke-WebRequest {
        param($Uri, $OutFile, $TimeoutSec = 0, [switch]$UseBasicParsing)
        if ($OutFile) { Copy-Item -LiteralPath (Join-Path $global:pattermRustRelease ([IO.Path]::GetFileName($Uri))) -Destination $OutFile }
        else { Microsoft.PowerShell.Utility\Invoke-WebRequest -UseBasicParsing -Uri $Uri -TimeoutSec $TimeoutSec }
    }
    function Install([string]$Release, [string]$Menu = $menu, [switch]$Update) {
        $global:pattermRustRelease = Join-Path $RustReleases $Release
        & (Join-Path $global:pattermRustRelease 'install.ps1') -InstallRoot $root -StartMenuDirectory $Menu -NoPath -Update:$Update
    }
    function Assert([bool]$Condition, [string]$Message) { if (-not $Condition) { throw $Message } }
    function Assert-Refused([string]$Message, [string]$Release = '0.0.1', [string]$Menu = $menu) {
        $failure = $null
        try { Install $Release $Menu } catch { $failure = $_.Exception.Message }
        Assert ([bool]$failure) "Expected failure: $Message"
        Assert ($failure -like "*$Message*") "Expected '$Message', not: $failure"
    }
    function Get-Shortcut {
        $shell = New-Object -ComObject WScript.Shell
        try { return $shell.CreateShortcut($link) } finally { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($shell) }
    }
    function Assert-EarlierKept {
        Assert (Test-Path -LiteralPath $earlierApp) 'The earlier version was removed.'
        Assert ((Get-Content -LiteralPath $earlierData -Raw).Trim() -eq 'the earlier data') 'The earlier data changed.'
        Assert (@(Get-ChildItem -LiteralPath (Split-Path $earlierData)).Count -eq 1) 'Something was added to the earlier data.'
    }
    function Assert-Installed([string]$Release) {
        Assert (@((Get-Item -LiteralPath $current).Target)[0] -like "*\versions\$Release") "current is not $Release."
        Assert ((& $launcher --version) -eq $Release) 'patterm --version names another version.'
        # Every install writes the shortcut again. The app's notifications need its ID.
        $item = (New-Object -ComObject Shell.Application).Namespace($menu).ParseName('Patterm.lnk')
        Assert ($item.ExtendedProperty('System.AppUserModel.ID') -eq 'Patterm.Desktop') 'The shortcut has no app ID.'
        Assert-EarlierKept
    }
    function Get-Hosts { return @((Get-Process patterm-host).Id | Sort-Object) -join ',' }

    try {
        New-Item -ItemType Directory -Force -Path (Split-Path $earlierApp), (Split-Path $launcher), $menu, (Split-Path $earlierData) | Out-Null
        Set-Content -LiteralPath $earlierData -Value 'the earlier data'
        Set-Content -LiteralPath (Join-Path $root 'versions\0.8.0\Patterm.cmd') -Value '@echo off'
        Set-Content -LiteralPath $launcher -Value '@call "%~dp0..\versions\0.8.0\Patterm.cmd" %*'
        Copy-Item -LiteralPath (Get-Command node.exe).Source -Destination $earlierApp
        $shortcut = Get-Shortcut
        $shortcut.TargetPath = $launcher
        $shortcut.WindowStyle = 7
        $shortcut.Save()
        $launcherHash = (Get-FileHash -LiteralPath $launcher).Hash
        $linkHash = (Get-FileHash -LiteralPath $link).Hash

        $electron = Start-Process -FilePath $earlierApp -ArgumentList '-e "setTimeout(() => {}, 600000)"' -PassThru
        Assert-Refused 'The earlier Patterm is running'
        $electron.Kill(); $electron.WaitForExit()
        $listener = New-Object Net.Sockets.TcpListener ([Net.IPAddress]::Loopback), $port
        $listener.Start()
        Assert-Refused "Another program is using port $port"
        $listener.Stop()
        $env:PATTERM_DATA_DIR = Split-Path $earlierData
        Assert-Refused 'holds the data of an earlier'
        $env:PATTERM_DATA_DIR = Join-Path $fixture 'data'
        # The Start menu fails after the switch, which has to be undone.
        $blocked = Join-Path $fixture 'not a directory'
        Set-Content -LiteralPath $blocked -Value 'blocked'
        Assert-Refused 'not a directory' '0.0.1' $blocked
        Assert (-not (Test-Path -LiteralPath $current)) 'A failed install stayed selected.'
        Assert ((Get-FileHash -LiteralPath $launcher).Hash -eq $launcherHash) 'A failed install changed the earlier command.'
        Assert ((Get-FileHash -LiteralPath $link).Hash -eq $linkHash) 'A failed install changed the earlier shortcut.'
        Assert (-not (Test-Path -LiteralPath $appConfig)) 'A failed install left a server for the app.'
        Assert-EarlierKept

        # Set in this session only, and someone's own choice of server is there.
        $env:XDG_CONFIG_HOME = Join-Path $fixture 'config'
        New-Item -ItemType Directory -Path (Split-Path $sessionConfig) | Out-Null
        Set-Content -LiteralPath $sessionConfig -Value '{"server_url":"https://example.invalid"}'
        Install '0.0.1'
        Assert-Installed '0.0.1'
        Assert ((Get-Content -LiteralPath $sessionConfig -Raw) -like '*example.invalid*') 'The install replaced a chosen server.'
        # Latin-1 keeps every byte, so a byte order mark would show.
        $written = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($appConfig))
        Assert ($written -ceq "{`"server_url`":`"http://127.0.0.1:$port`"}`n") "The app's server is: $written"
        $shortcut = Get-Shortcut
        Assert ($shortcut.TargetPath -eq (Join-Path $current 'target\release\patterm-ui.exe')) "The shortcut opens $($shortcut.TargetPath)."
        Assert ($shortcut.WindowStyle -eq 1) 'The shortcut opens the app minimised.'
        $details = [Diagnostics.FileVersionInfo]::GetVersionInfo($shortcut.TargetPath)
        Assert ($details.ProductName -eq 'Patterm' -and $details.ProductVersion -eq '0.0.1') 'The app has no name or version.'
        if ($CheckApp) {
            # As from the Start menu: only its settings name the port.
            $env:XDG_CONFIG_HOME = $env:PATTERM_PORT = $null
            $app = Start-Process -FilePath $shortcut.TargetPath -PassThru
            Assert (-not $app.WaitForExit(15000)) "The app ended with $($app.ExitCode)."
            $connections = @(Get-NetTCPConnection -OwningProcess $app.Id -RemotePort $port -State Established -ErrorAction SilentlyContinue)
            Assert ($connections.Count -gt 0) "The app is not connected to port $port."
            Write-Host "The app is connected to port $port."
            $app.Kill(); $app.WaitForExit()
        }

        $hosts = Get-Hosts
        Assert ([bool]$hosts) 'No terminal host runs.'
        Assert-Refused 'rerun with -Update' '0.0.2'
        Add-Content -LiteralPath (Join-Path $root 'patterm.env') -Value 'KEPT="yes"'
        Install '0.0.2' -Update
        Assert-Installed '0.0.2'
        Assert ((Get-Content -LiteralPath (Join-Path $root 'patterm.env')) -contains 'KEPT="yes"') 'An update dropped a setting.'

        # As the server starts an update: `patterm-service job`.
        $release = Join-Path $RustReleases '0.0.3'
        $package = Join-Path $release 'patterm-0.0.3-windows-x64.zip'
        $result = Join-Path $fixture 'update.result'
        $log = Join-Path $fixture 'update.log'
        $arguments = @('job', '--unit', 'patterm-update-ci', '--log', $log, '--result', $result, '--',
            'powershell.exe', '-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass',
            '-File', (Join-Path $root 'versions\0.0.2\scripts\install-release.ps1'), '-Update', '-InstallRoot', $root,
            '-Version', '0.0.3', '-Sha256', (Get-FileHash -LiteralPath $package).Hash.ToLowerInvariant(), '-Package', $package,
            '-Manifest', (Join-Path $release 'manifest.json'), '-Signature', (Join-Path $release 'manifest.json.minisig'))
        $job = Start-Process -FilePath (Join-Path $root 'versions\0.0.2\target\release\patterm-service.exe') -PassThru `
            -ArgumentList (($arguments | ForEach-Object { '"' + $_ + '"' }) -join ' ')
        for ($waited = 0; $waited -lt 120 -and -not (Test-Path -LiteralPath $result); $waited++) { Start-Sleep -Seconds 1 }
        if (Test-Path -LiteralPath $log) { Get-Content -LiteralPath $log | Write-Host }
        Assert ((Test-Path -LiteralPath $result) -and (Get-Content -LiteralPath $result -Raw).Trim() -eq '0') 'The update the server started failed.'
        Assert-Installed '0.0.3'
        Assert ((Get-Hosts) -eq $hosts) 'An update restarted the hosts.'

        $stop = Start-Process -FilePath $service -ArgumentList 'stop' -PassThru
        [void]$stop.Handle
        $stop.WaitForExit()
        Assert ($stop.ExitCode -eq 0) 'The service did not stop.'
        Assert (-not (Get-Process patterm-server -ErrorAction SilentlyContinue)) 'The server outlived its service.'
        Assert ((Get-Hosts) -eq $hosts) 'The hosts did not outlive the server.'
        Write-Host 'Rust release installed over an earlier Electron app, updated twice, and stopped: PASS'
    } finally {
        if ($listener) { $listener.Stop() }
        foreach ($process in @($electron, $app)) { if ($process -and -not $process.HasExited) { $process.Kill() } }
        Get-Content -Path (Join-Path $fixture 'data\logs\*.log') -Tail 60 -ErrorAction SilentlyContinue
        Get-Process patterm-* -ErrorAction SilentlyContinue | Stop-Process -Force
        Remove-ItemProperty -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'Patterm' -ErrorAction SilentlyContinue
        Remove-Variable pattermRustRelease -Scope Global -ErrorAction SilentlyContinue
    }
}
if ($RustReleases) { Test-RustReleases; return }

Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$installer = Join-Path $PSScriptRoot '../scripts/release/install.ps1'
$fixture = Join-Path ([IO.Path]::GetTempPath()) ('patterm-installer-test-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $fixture | Out-Null
$originalPath = $env:Path
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
$startMenu = Join-Path $fixture 'Start menu with spaces'
$global:pattermInstallerFixture = @{ Version = '1.2.3'; BadChecksum = $false; MissingAsset = $false; Directory = $fixture }
function Get-CimInstance {
    param($ClassName, $Filter)
    $global:pattermInstallerFixture.ProcessChecks++
    $running = $global:pattermInstallerFixture.RunningApp
    if ($global:pattermInstallerFixture.RunningAfterCheck -and $global:pattermInstallerFixture.ProcessChecks -lt $global:pattermInstallerFixture.RunningAfterCheck) { return @() }
    if ($running) {
        $name = [IO.Path]::GetFileName($running)
        if ($Filter -notlike "*'$name'*") { return @() }
        return [pscustomobject]@{ ExecutablePath = $running; ProcessId = 12345 }
    }
    return @()
}
function Invoke-RestMethod {
    param($Uri, $Headers)
    $assets = @(
        [pscustomobject]@{ name = "patterm-$($global:pattermInstallerFixture.Version)-windows-x64.zip"; browser_download_url = 'https://example.invalid/package' },
        [pscustomobject]@{ name = "patterm-$($global:pattermInstallerFixture.Version)-windows-x64.zip.sha256"; browser_download_url = 'https://example.invalid/checksum' }
    )
    if ($global:pattermInstallerFixture.MissingAsset) { $assets = @() }
    return [pscustomobject]@{ tag_name = "v$($global:pattermInstallerFixture.Version)"; assets = $assets }
}
function Invoke-WebRequest {
    param($Uri, $OutFile, [switch]$UseBasicParsing)
    if ($Uri -eq 'https://example.invalid/package') { Copy-Item (Join-Path $global:pattermInstallerFixture.Directory 'package.zip') $OutFile }
    else {
        $hash = (Get-FileHash (Join-Path $global:pattermInstallerFixture.Directory 'package.zip')).Hash
        if ($global:pattermInstallerFixture.BadChecksum) { $hash = '0' * 64 }
        [IO.File]::WriteAllText($OutFile, "$hash  patterm-$($global:pattermInstallerFixture.Version)-windows-x64.zip`n")
    }
}
function Make-Package([switch]$Unsafe, [switch]$Legacy) {
    $zip = Join-Path $fixture 'package.zip'
    if (Test-Path $zip) { Remove-Item $zip }
    $archive = [IO.Compression.ZipFile]::Open($zip, [IO.Compression.ZipArchiveMode]::Create)
    try {
        $files = @{
            'Patterm.cmd' = "@echo off`r`necho launched:%*`r`n"
            'BUILD' = "version=$($global:pattermInstallerFixture.Version)`ncommit=synthetic`n"
            'resources/native/patterm-terminal-core.exe' = 'synthetic test file'
        }
        $exe = if ($Legacy) { 'electron/electron.exe' } else { 'electron/Patterm.exe' }
        $files[$exe] = 'synthetic test file'
        if (-not $Legacy) { $files['electron/electron.exe'] = $files[$exe] }
        if ($Unsafe) { $files['../escaped.txt'] = 'must never be extracted' }
        foreach ($file in $files.Keys) {
            $entry = $archive.CreateEntry("patterm-$($global:pattermInstallerFixture.Version)-windows-x64/$file")
            $writer = New-Object IO.StreamWriter($entry.Open())
            try { $writer.Write($files[$file]) } finally { $writer.Dispose() }
        }
        if (-not $Legacy) {
            [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive,
                (Join-Path $PSScriptRoot '../public/icons/icon.ico'),
                "patterm-$($global:pattermInstallerFixture.Version)-windows-x64/dist/renderer/icons/icon.ico")
        }
    } finally { $archive.Dispose() }
}
function Expect-Failure($Root, $Message) {
    $failed = $false
    try { & $installer -InstallRoot $Root -StartMenuDirectory $startMenu -NoPath } catch {
        if ($_.Exception.Message -notlike "*$Message*") { throw }
        $failed = $true
    }
    if (-not $failed) { throw "Expected failure: $Message" }
    if (Test-Path $Root) { throw 'A failed validation created an installation.' }
}
function Assert-Shortcut($Root, $Icon, [int]$ExpectedLinks = 1) {
    $Icon = [IO.Path]::GetFullPath($Icon)
    if (-not (Test-Path -LiteralPath $Icon -PathType Leaf)) { throw 'Shortcut icon file is missing.' }
    $shortcutPath = Join-Path $startMenu 'Patterm.lnk'
    if (-not (Test-Path -LiteralPath $shortcutPath -PathType Leaf)) { throw 'Installer did not create a Start menu entry.' }
    $shell = New-Object -ComObject WScript.Shell
    $shortcut = $shell.CreateShortcut($shortcutPath)
    try {
        if ($shortcut.TargetPath -ne (Join-Path $Root 'bin/patterm.cmd')) { throw 'Shortcut does not use the stable launcher.' }
        if ($shortcut.WorkingDirectory -ne $Root) { throw 'Shortcut working directory is incorrect.' }
        if ($shortcut.IconLocation -ne "$Icon,0") { throw "Shortcut icon is incorrect: $($shortcut.IconLocation)" }
    } finally {
        [void][Runtime.InteropServices.Marshal]::ReleaseComObject($shortcut)
        [void][Runtime.InteropServices.Marshal]::ReleaseComObject($shell)
    }
    $shell = New-Object -ComObject Shell.Application
    $folder = $shell.NameSpace($startMenu)
    $item = $folder.ParseName('Patterm.lnk')
    try {
        if ($item.ExtendedProperty('System.AppUserModel.ID') -ne 'Patterm.Desktop') { throw 'Shortcut identity does not match Electron.' }
    } finally {
        [void][Runtime.InteropServices.Marshal]::ReleaseComObject($item)
        [void][Runtime.InteropServices.Marshal]::ReleaseComObject($folder)
        [void][Runtime.InteropServices.Marshal]::ReleaseComObject($shell)
    }
    if (@(Get-ChildItem -LiteralPath $startMenu -Filter '*.lnk').Count -ne $ExpectedLinks) { throw 'Repeat installs created duplicate shortcuts.' }
}
function Write-LegacyShortcut([string]$Target, [string]$AppId) {
    $shell = New-Object -ComObject WScript.Shell
    $link = $shell.CreateShortcut((Join-Path $startMenu 'Electron.lnk'))
    try { $link.TargetPath = $Target; $link.Save() } finally {
        [void][Runtime.InteropServices.Marshal]::ReleaseComObject($link)
        [void][Runtime.InteropServices.Marshal]::ReleaseComObject($shell)
    }
    [PattermShortcut]::SetAppId((Join-Path $startMenu 'Electron.lnk'), $AppId)
}
try {
    Make-Package
    $root = Join-Path $fixture 'install with spaces'
    & $installer -InstallRoot $root -StartMenuDirectory $startMenu -NoPath
    Assert-Shortcut $root (Join-Path $root 'patterm.ico')
    $launcher = Join-Path $root 'bin/patterm.cmd'
    $result = & $launcher 'hello world'
    if ($result -ne 'launched:"hello world"' -and $result -ne 'launched:hello world') { throw "Launcher did not forward arguments: $result" }
    & $installer -InstallRoot $root -StartMenuDirectory $startMenu -NoPath
    Assert-Shortcut $root (Join-Path $root 'patterm.ico')
    $legacyLink = Join-Path $startMenu 'Electron.lnk'
    $oldExe = Join-Path $root 'versions/1.2.3/electron/Patterm.exe'
    Write-LegacyShortcut $oldExe 'Patterm.Desktop'
    & $installer -InstallRoot $root -StartMenuDirectory $startMenu -NoPath
    if (Test-Path -LiteralPath $legacyLink) { throw 'Patterm-owned Electron shortcut was not removed.' }
    foreach ($other in @(@{ Target = $oldExe; Id = 'Other.App' }, @{ Target = $PSHOME + '/powershell.exe'; Id = 'Patterm.Desktop' })) {
        Write-LegacyShortcut $other.Target $other.Id
        & $installer -InstallRoot $root -StartMenuDirectory $startMenu -NoPath
        if (-not (Test-Path -LiteralPath $legacyLink)) { throw 'Installer removed an unrelated Electron shortcut.' }
        Assert-Shortcut $root (Join-Path $root 'patterm.ico') 2
        Remove-Item -LiteralPath $legacyLink
    }
    # The new bootstrap must be able to repair an old updater's leftovers without
    # querying releases, touching the launcher, or doing another installation.
    Write-LegacyShortcut $oldExe 'Patterm.Desktop'
    $beforeRepair = (Get-FileHash -LiteralPath (Join-Path $root 'bin/patterm.cmd')).Hash
    $savedInvoke = ${function:Invoke-RestMethod}
    function Invoke-RestMethod { throw 'Repair-only must not contact a release provider.' }
    try { & $installer -InstallRoot $root -StartMenuDirectory $startMenu -RepairShortcutsOnly } finally { ${function:Invoke-RestMethod} = $savedInvoke }
    if (Test-Path -LiteralPath $legacyLink) { throw 'Repair-only left the owned Electron shortcut.' }
    if ((Get-FileHash -LiteralPath (Join-Path $root 'bin/patterm.cmd')).Hash -ne $beforeRepair) { throw 'Repair-only changed the launcher.' }
    $global:pattermInstallerFixture.Version = '1.2.4'
    Make-Package
    & $installer -InstallRoot $root -StartMenuDirectory $startMenu -NoPath
    Assert-Shortcut $root (Join-Path $root 'patterm.ico')
    if ((Get-Content -LiteralPath $launcher -Raw) -notlike '*versions\1.2.4\Patterm.cmd*') { throw 'Upgrade did not select the new version.' }
    $previousLauncher = Get-Content -LiteralPath $launcher -Raw
    function Expect-UpdateFailure([string]$Message, [string]$Menu = $startMenu) {
        $shortcutHash = (Get-FileHash -LiteralPath (Join-Path $startMenu 'Patterm.lnk')).Hash
        $failed = $false
        try { & $installer -InstallRoot $root -StartMenuDirectory $Menu -NoPath } catch {
            if ($_.Exception.Message -notlike "*$Message*") { throw }
            $failed = $true
        }
        if (-not $failed) { throw "Expected update failure: $Message" }
        if ((Get-Content -LiteralPath $launcher -Raw) -cne $previousLauncher) { throw 'A failed update changed the launcher.' }
        if ((Get-FileHash -LiteralPath (Join-Path $startMenu 'Patterm.lnk')).Hash -cne $shortcutHash) { throw 'A failed update changed the Start menu shortcut.' }
        if (@(Get-ChildItem -LiteralPath $startMenu -Filter '.patterm-*.lnk').Count) { throw 'Failed update left a pending shortcut.' }
        Assert-Shortcut $root (Join-Path $root 'patterm.ico')
        if ((& $launcher 'still usable') -notlike 'launched:*') { throw 'Previous launcher stopped working.' }
    }
    $global:pattermInstallerFixture.Version = '1.2.3'
    Make-Package
    Expect-UpdateFailure 'newer than'
    $global:pattermInstallerFixture.Version = '1.2.5'
    Make-Package
    foreach ($exe in @('electron.exe', 'Patterm.exe')) {
        $global:pattermInstallerFixture.RunningApp = Join-Path $root "versions/1.2.4/electron/$exe"
        Expect-UpdateFailure 'Patterm is running'
    }
    # An app started during setup fails the final check, after the new shortcut
    # has been prepared. The original link must remain byte-for-byte intact.
    $global:pattermInstallerFixture.ProcessChecks = 0
    $global:pattermInstallerFixture.RunningAfterCheck = 2
    Expect-UpdateFailure 'Patterm is running'
    $global:pattermInstallerFixture.RunningAfterCheck = $null
    $global:pattermInstallerFixture.RunningApp = $null
    # The in-app updater pins the checksum from the signed release manifest.
    $failed = $false
    try { & $installer -InstallRoot $root -StartMenuDirectory $startMenu -NoPath -Sha256 ('f' * 64) } catch {
        if ($_.Exception.Message -notlike '*signed release manifest*') { throw }
        $failed = $true
    }
    if (-not $failed -or (Get-Content -LiteralPath $launcher -Raw) -cne $previousLauncher) { throw 'A package that does not match the manifest checksum was installed.' }
    $heldLock = [IO.File]::Open((Join-Path $root '.install.lock'), [IO.FileMode]::Open, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
    try { Expect-UpdateFailure 'Another Patterm installer' } finally { $heldLock.Dispose() }
    $blockedMenu = Join-Path $fixture 'not a directory'
    [IO.File]::WriteAllText($blockedMenu, 'blocked')
    # A late setup failure must leave the old version selected.
    $failed = $false
    try { & $installer -InstallRoot $root -StartMenuDirectory $blockedMenu -NoPath } catch { $failed = $true }
    if (-not $failed -or (Get-Content -LiteralPath $launcher -Raw) -cne $previousLauncher) { throw 'A late setup failure switched versions.' }
    if (@(Get-ChildItem -LiteralPath (Join-Path $root 'bin') -Filter '*.tmp').Count) { throw 'Failed update left a pending launcher.' }
    & $installer -InstallRoot $root -StartMenuDirectory $startMenu -NoPath
    if ((Get-Content -LiteralPath $launcher -Raw) -notlike '*versions\1.2.5\Patterm.cmd*') { throw 'Retry did not finish the update.' }
    foreach ($nextVersion in @('1.2.6-beta.2', '1.2.6-beta.10', '1.2.6')) {
        $global:pattermInstallerFixture.Version = $nextVersion
        Make-Package
        & $installer -InstallRoot $root -StartMenuDirectory $startMenu -NoPath -Version $nextVersion
    }
    $previousLauncher = Get-Content -LiteralPath $launcher -Raw
    $global:pattermInstallerFixture.Version = '1.2.6-beta.10'
    Make-Package
    Expect-UpdateFailure 'newer than'
    & $installer -InstallRoot $root -StartMenuDirectory $startMenu -NoPath -AllowDowngrade
    if ((Get-Content -LiteralPath $launcher -Raw) -notlike '*versions\1.2.6-beta.10\Patterm.cmd*') { throw 'Explicit downgrade was not selected.' }
    if ($env:Path -ne $originalPath -or [Environment]::GetEnvironmentVariable('Path', 'User') -ne $userPath) { throw 'Isolated install changed PATH.' }
    $global:pattermInstallerFixture.Version = '1.2.4'
    Make-Package
    $global:pattermInstallerFixture.BadChecksum = $true
    Expect-Failure (Join-Path $fixture 'bad-hash') 'checksum verification failed'
    $global:pattermInstallerFixture.BadChecksum = $false
    Make-Package -Unsafe
    Expect-Failure (Join-Path $fixture 'unsafe-archive') 'Unsafe archive entry'
    if (Test-Path (Join-Path $fixture 'escaped.txt')) { throw 'Archive escaped its staging directory.' }
    Make-Package -Legacy
    $legacyRoot = Join-Path $fixture 'legacy package'
    & $installer -InstallRoot $legacyRoot -StartMenuDirectory $startMenu -NoPath
    Assert-Shortcut $legacyRoot (Join-Path $legacyRoot 'versions/1.2.4/electron/electron.exe')
    $global:pattermInstallerFixture.MissingAsset = $true
    Expect-Failure (Join-Path $fixture 'missing-asset') 'no Windows x64 package'
    if ($PackageDirectory) {
        $packages = @(Get-ChildItem -LiteralPath $PackageDirectory -Filter 'patterm-*-windows-x64.zip')
        if ($packages.Count -ne 1 -or $packages[0].Name -notmatch '^patterm-(.+)-windows-x64\.zip$') { throw 'Expected one built Windows package.' }
        $global:pattermInstallerFixture.Version = $Matches[1]
        $global:pattermInstallerFixture.MissingAsset = $false
        Copy-Item -LiteralPath $packages[0].FullName -Destination (Join-Path $fixture 'package.zip') -Force
        $realRoot = Join-Path $fixture 'real package with spaces'
        & $installer -InstallRoot $realRoot -StartMenuDirectory $startMenu -NoPath
        Assert-Shortcut $realRoot (Join-Path $realRoot 'patterm.ico')
        $installed = Join-Path $realRoot "versions/$($global:pattermInstallerFixture.Version)"
        if (-not (Test-Path -LiteralPath (Join-Path $installed 'electron/Patterm.exe'))) { throw 'Built package did not rename the executable.' }
        # v0.2.7's installed updater validates these paths before it can switch
        # versions; a tolerant installer in the new zip cannot change that gate.
        foreach ($file in @('Patterm.cmd', 'electron/electron.exe', 'resources/native/patterm-terminal-core.exe', 'BUILD')) {
            if (-not (Test-Path -LiteralPath (Join-Path $installed $file) -PathType Leaf)) { throw "Built package breaks legacy installer validation: missing $file." }
        }
        if ((Get-FileHash -LiteralPath (Join-Path $installed 'electron/Patterm.exe')).Hash -ne (Get-FileHash -LiteralPath (Join-Path $installed 'electron/electron.exe')).Hash) { throw 'Branded executable differs from its compatibility copy.' }
        if ((Get-Content -LiteralPath (Join-Path $installed 'Patterm.cmd') -Raw) -notlike '*\electron\Patterm.exe*') { throw 'Built launcher does not use Patterm.exe.' }
        $exe = Join-Path $installed 'electron/Patterm.exe'
        $versionInfo = [Diagnostics.FileVersionInfo]::GetVersionInfo($exe)
        if ($versionInfo.ProductName -ne 'Patterm' -or $versionInfo.FileDescription -ne 'Patterm') { throw "Built executable still displays the wrong product name: $($versionInfo.ProductName) / $($versionInfo.FileDescription)" }
        if ($versionInfo.ProductVersion -ne $global:pattermInstallerFixture.Version) { throw 'Built executable reports the wrong product version.' }
        if (-not (Test-Path -LiteralPath (Join-Path $installed 'electron/resources/app/main.cjs'))) { throw 'Direct executable launch has no app bootstrap.' }
        # The prebuilt llama.cpp CPU binary for semantic search must load with
        # the packaged Electron's Node. A script file avoids native argument quoting.
        $runtimeCheck = Join-Path $installed 'semantic-runtime-check.cjs'
        Set-Content -LiteralPath $runtimeCheck -Value "import('node-llama-cpp').then((m) => m.getLlama({ gpu: false, build: 'never', skipDownload: true })).then(() => process.exit(0), (error) => { console.error(error); process.exit(1); });"
        $env:ELECTRON_RUN_AS_NODE = '1'
        try {
            & $exe $runtimeCheck
            if ($LASTEXITCODE -ne 0) { throw 'The semantic search runtime does not load in the built package.' }
        } finally {
            Remove-Item Env:ELECTRON_RUN_AS_NODE
            Remove-Item -LiteralPath $runtimeCheck -Force
        }
        if ($CheckStartRegistration) {
            & (Join-Path $PSScriptRoot 'windowsStartRegistrationSmoke.ps1') -Executable $exe -Directory $fixture
        }
        Write-Host 'Actual built Windows package installation: PASS'
    }
    Write-Host 'Windows installer smoke: installation, Start menu entry, icon, application identity, spaced paths, launcher arguments, repeat install, upgrade, legacy package, PATH isolation, bad checksum, unsafe archive and missing asset PASS'
} finally {
    Remove-Item -LiteralPath $fixture -Recurse -Force
    Remove-Variable pattermInstallerFixture -Scope Global
}
