param([Parameter(Mandatory)][string]$RustReleases, [switch]$CheckApp)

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
Test-RustReleases
