# Installs or updates a Patterm Rust Windows release for this user. No
# administrator rights are needed.
#
# The Windows counterpart of install-rust.sh. It unpacks into
# <InstallRoot>\versions\<version>, points the <InstallRoot>\current junction
# at it, writes <InstallRoot>\patterm.env with `patterm-server install-service`
# and starts patterm-service, which Windows also starts at sign-in. Terminal and
# agent hosts run outside the service, so they keep going across an update.
#
# An update checks the signed manifest with the installed server's own key. A
# first install has nothing to check it with unless minisign is on PATH: it
# trusts GitHub over HTTPS for the manifest, whose SHA-256 checks the package.
#
# The earlier, Electron-based Patterm used the same directory. Its versions and
# data stay; the Start menu entry and the patterm command become this one's.
#
# Releases publish this as install.ps1.
# Usage: install.ps1 [-Version VERSION] [-Update] [-NoPath]
#        install.ps1 -Update -Version VERSION -Package FILE -Sha256 SHA256
#                    -Manifest FILE -Signature FILE
[CmdletBinding()]
param(
    [string]$InstallRoot = (Join-Path $env:LOCALAPPDATA 'Patterm'),
    [string]$StartMenuDirectory = [Environment]::GetFolderPath('Programs'),
    [string]$Version,
    [switch]$Update,
    [switch]$NoPath,
    [string]$Package,
    [string]$Sha256,
    [string]$Manifest,
    [string]$Signature
)

Set-StrictMode -Version 2
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$repo = '@PATTERM_REPO@'
# The release workflow fills in the key from scripts/release/minisign.pub.
$publicKey = '@MINISIGN_PUBLIC_KEY@'
$healthTimeout = 600
$versionPattern = '^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$'
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'

if ($env:OS -ne 'Windows_NT') { throw 'This installer requires Windows.' }
$architecture = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
if ($architecture -ne 'AMD64') { throw "There is no Patterm release for Windows on $architecture." }
if ($publicKey.StartsWith('@')) { throw 'Run the install.ps1 attached to a release.' }
$releaseUrl = if ($env:PATTERM_RELEASE_URL) { $env:PATTERM_RELEASE_URL.TrimEnd('/') } else { $null }
if ($Version) {
    $Version = $Version -replace '^v', ''
    if ($Version -notmatch $versionPattern) { throw 'Invalid requested version.' }
}
$inApp = [bool]($Package -or $Sha256 -or $Manifest -or $Signature)
if ($inApp -and -not ($Package -and $Sha256 -and $Manifest -and $Signature -and $Version)) {
    throw 'An in-app install needs -Version, -Package, -Sha256, -Manifest and -Signature.'
}

$InstallRoot = [IO.Path]::GetFullPath($InstallRoot).TrimEnd('\')
$current = Join-Path $InstallRoot 'current'
$versions = Join-Path $InstallRoot 'versions'
$settings = Join-Path $InstallRoot 'patterm.env'
$bin = Join-Path $InstallRoot 'bin'
$launcher = Join-Path $bin 'patterm.cmd'
$shortcutPath = Join-Path $StartMenuDirectory 'Patterm.lnk'
$binaries = @('patterm-server.exe', 'patterm-host.exe', 'patterm-mcp.exe', 'patterm-service.exe')

# Runs a program to its end and returns what it printed. A non-zero exit throws.
function Invoke-Program([string]$File, [string[]]$Arguments, [hashtable]$Environment = @{}) {
    $start = New-Object Diagnostics.ProcessStartInfo
    $start.FileName = $File
    # Windows PowerShell 5.1 has no ArgumentList. No argument here ends in a
    # backslash or holds a quote, so quoting each one is enough.
    foreach ($argument in $Arguments) {
        if ($argument.Contains('"') -or $argument.EndsWith('\')) { throw "Unsupported argument: $argument" }
    }
    $start.Arguments = ($Arguments | ForEach-Object { '"' + $_ + '"' }) -join ' '
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    foreach ($name in @('PATTERM_PORT', 'PATTERM_PUBLIC_ORIGIN', 'PATTERM_APP_ROOT', 'PATTERM_RENDERER_DIR', 'PATTERM_DATA_DIR', 'PATTERM_SERVICE')) {
        [void]$start.EnvironmentVariables.Remove($name)
    }
    foreach ($name in $Environment.Keys) { $start.EnvironmentVariables[$name] = $Environment[$name] }
    $process = [Diagnostics.Process]::Start($start)
    $errors = $process.StandardError.ReadToEndAsync()
    $output = $process.StandardOutput.ReadToEnd()
    $process.WaitForExit()
    if ($process.ExitCode -ne 0) {
        throw "$([IO.Path]::GetFileName($File)) $($Arguments[0]) failed ($($process.ExitCode)): $($errors.Result.Trim()) $($output.Trim())"
    }
    return $output
}

# The service itself keeps running after `start`, so its output can't be
# waited for: only the command's own exit code is.
function Invoke-Service([string]$Root, [string]$Command) {
    $file = Join-Path $Root 'target\release\patterm-service.exe'
    $process = Start-Process -FilePath $file -ArgumentList $Command -WindowStyle Hidden -PassThru
    # Reading the handle now keeps the exit code readable later in 5.1.
    [void]$process.Handle
    $process.WaitForExit()
    return $process.ExitCode
}

function Test-ServiceActive {
    if (-not (Test-Path -LiteralPath (Join-Path $current 'target\release\patterm-service.exe'))) { return $false }
    return (Invoke-Service $current 'status') -eq 0
}

function Get-Setting([string]$Name) {
    if (-not (Test-Path -LiteralPath $settings)) { return $null }
    foreach ($line in [IO.File]::ReadAllLines($settings)) {
        if ($line -match ('^' + $Name + '="(.*)"$')) { return [Regex]::Replace($Matches[1], '\\(.)', '$1') }
    }
    return $null
}

function Get-BuildVersion([string]$Root) {
    $build = Join-Path $Root 'BUILD'
    if (-not (Test-Path -LiteralPath $build)) { return $null }
    foreach ($line in [IO.File]::ReadAllLines($build)) { if ($line -match '^version=(.+)$') { return $Matches[1].Trim() } }
    return $null
}

function Test-VersionOlder([string]$Left, [string]$Right) {
    $a = $Left -split '-', 2
    $b = $Right -split '-', 2
    $core = ([version]$a[0]).CompareTo([version]$b[0])
    if ($core -ne 0) { return $core -lt 0 }
    if ($a.Count -eq 1) { return $false }
    if ($b.Count -eq 1) { return $true }
    $ap = $a[1].Split('.')
    $bp = $b[1].Split('.')
    for ($i = 0; $i -lt [Math]::Min($ap.Count, $bp.Count); $i++) {
        if ($ap[$i] -ceq $bp[$i]) { continue }
        $an = $ap[$i] -match '^\d+$'
        $bn = $bp[$i] -match '^\d+$'
        if ($an -and $bn) { return [decimal]$ap[$i] -lt [decimal]$bp[$i] }
        if ($an -ne $bn) { return $an }
        return [string]::CompareOrdinal($ap[$i], $bp[$i]) -lt 0
    }
    return $ap.Count -lt $bp.Count
}

# The version directory a junction names, or nothing.
function Get-CurrentTarget {
    $item = Get-Item -LiteralPath $current -Force -ErrorAction SilentlyContinue
    if (-not $item) { return $null }
    if (-not ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw "$current is not a junction; move it aside before installing." }
    return [string](@($item.Target)[0])
}

function Set-Current([string]$Target) {
    if (Get-CurrentTarget) { [IO.Directory]::Delete($current) }
    [void](New-Item -ItemType Junction -Path $current -Target $Target)
}

# Whether a process runs from the directory or names it, such as an agent's MCP
# helper the previous server started.
function Test-InUse([string]$Directory) {
    $prefix = $Directory.TrimEnd('\') + '\'
    foreach ($process in @(Get-CimInstance Win32_Process)) {
        foreach ($text in @($process.ExecutablePath, $process.CommandLine)) {
            if ($text -and $text.IndexOf($prefix, [StringComparison]::OrdinalIgnoreCase) -ge 0) { return $true }
        }
    }
    return $false
}

function Confirm-Release([string]$Root, [string]$Archive, [string]$Approved, [string]$ForVersion) {
    [void](Invoke-Program (Join-Path $Root 'target\release\patterm-server.exe') @(
        'verify-release', '--manifest', $Manifest, '--signature', $Signature, '--sha256', $Approved,
        '--archive', $Archive, '--version', $ForVersion, '--platform', 'windows', '--arch', 'x64',
        '--public-key', (Join-Path $Root 'scripts\minisign.pub')))
}

# install-service writes only the settings it manages. Every other line of the
# previous file stays as it was.
function Write-Settings([string]$Root, [string]$DataDirectory, [string]$Temp) {
    $origin = Get-Setting 'PATTERM_PUBLIC_ORIGIN'
    $arguments = @('install-service', '--output-dir', $Temp, '--data-dir', $DataDirectory, '--app-root', $Root, '--port', $servicePort)
    if ($origin) { $arguments += @('--public-origin', $origin) }
    [void](Invoke-Program (Join-Path $Root 'target\release\patterm-server.exe') $arguments)
    $managed = [IO.File]::ReadAllLines((Join-Path $Temp 'patterm.env'))
    $names = @($managed | ForEach-Object { $_.Split('=')[0] })
    $kept = @()
    if (Test-Path -LiteralPath $settings) {
        $kept = @([IO.File]::ReadAllLines($settings) | Where-Object { $names -notcontains $_.Split('=')[0] })
    }
    $staged = "$settings.new"
    [IO.File]::WriteAllLines($staged, [string[]]($kept + $managed), (New-Object Text.UTF8Encoding $false))
    if (Test-Path -LiteralPath $settings) { [IO.File]::Replace($staged, $settings, "$settings.previous") }
    else { [IO.File]::Move($staged, $settings) }
}

# Gives the Start menu entry the app's own identity (IDENTITY in Rune's
# notifications), so a pinned entry and its window share a taskbar button and
# notifications show its name and icon. WScript.Shell can't write it.
function Set-ShortcutIdentity([string]$Path) {
    if (-not ('PattermShortcut' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class PattermShortcut {
    [StructLayout(LayoutKind.Sequential)]
    public struct PropertyKey { public Guid Format; public uint Id; }
    [StructLayout(LayoutKind.Explicit, Size = 24)]
    public struct PropVariant {
        [FieldOffset(0)] public ushort Type;
        [FieldOffset(8)] public IntPtr Value;
    }
    [ComImport, Guid("886D8EEB-8CF2-4446-8D02-CDBA1DBDCF99"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    public interface IPropertyStore {
        [PreserveSig] int GetCount(out uint count);
        [PreserveSig] int GetAt(uint index, out PropertyKey key);
        [PreserveSig] int GetValue(ref PropertyKey key, out PropVariant value);
        [PreserveSig] int SetValue(ref PropertyKey key, ref PropVariant value);
        [PreserveSig] int Commit();
    }
    [DllImport("shell32.dll", CharSet = CharSet.Unicode)]
    private static extern int SHGetPropertyStoreFromParsingName(string path, IntPtr context, uint flags, ref Guid iid, out IPropertyStore store);

    public static void SetAppId(string path, string appId) {
        Guid iid = typeof(IPropertyStore).GUID;
        IPropertyStore store;
        Marshal.ThrowExceptionForHR(SHGetPropertyStoreFromParsingName(path, IntPtr.Zero, 2, ref iid, out store)); // GPS_READWRITE
        var key = new PropertyKey { Format = new Guid("9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3"), Id = 5 }; // PKEY_AppUserModel_ID
        var value = new PropVariant { Type = 31, Value = Marshal.StringToCoTaskMemUni(appId) }; // VT_LPWSTR
        try {
            Marshal.ThrowExceptionForHR(store.SetValue(ref key, ref value));
            Marshal.ThrowExceptionForHR(store.Commit());
        } finally {
            Marshal.FreeCoTaskMem(value.Value);
            Marshal.ReleaseComObject(store);
        }
    }
}
'@
    }
    [PattermShortcut]::SetAppId($Path, 'Patterm.Desktop')
}

function Install-Launcher {
    [void](New-Item -ItemType Directory -Path $bin -Force)
    $lines = @(
        '@echo off',
        'if /i "%~1"=="--headless" (',
        '  "%~dp0..\current\target\release\patterm-service.exe" start',
        '  exit /b',
        ')',
        # The app has no console to print to.
        'if /i "%~1"=="--version" (',
        '  for /f "tokens=2 delims==" %%v in (''findstr /b version= "%~dp0..\current\BUILD"'') do @echo %%v',
        '  exit /b',
        ')',
        'if exist "%~dp0..\current\target\release\patterm-ui.exe" (',
        '  start "" "%~dp0..\current\target\release\patterm-ui.exe" %*',
        ') else (',
        "  start `"`" `"http://127.0.0.1:$servicePort/`"",
        ')'
    )
    [IO.File]::WriteAllText($launcher, (($lines -join "`r`n") + "`r`n"), [Text.Encoding]::ASCII)
    [void](New-Item -ItemType Directory -Path $StartMenuDirectory -Force)
    # An existing shortcut would keep Electron's icon and window state.
    if (Test-Path -LiteralPath $shortcutPath) { Remove-Item -LiteralPath $shortcutPath -Force }
    $shell = New-Object -ComObject WScript.Shell
    try {
        $shortcut = $shell.CreateShortcut($shortcutPath)
        $app = Join-Path $current 'target\release\patterm-ui.exe'
        if (Test-Path -LiteralPath $app) {
            $shortcut.TargetPath = $app
        } else {
            $shortcut.TargetPath = Join-Path $bin 'patterm.cmd'
            $shortcut.WindowStyle = 7 # Minimise the brief command launcher.
        }
        $shortcut.WorkingDirectory = $InstallRoot
        $shortcut.Description = 'Patterm agent workbench'
        $shortcut.Save()
    } finally { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($shell) }
    try { Set-ShortcutIdentity $shortcutPath }
    catch { Write-Warning "The Start menu entry may open a second taskbar button: $($_.Exception.Message)" }
    if (-not $NoPath) {
        $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
        if (($userPath -split ';') -notcontains $bin) {
            $updated = if ($userPath) { $userPath.TrimEnd(';') + ';' + $bin } else { $bin }
            [Environment]::SetEnvironmentVariable('Path', $updated, 'User')
        }
        if (($env:Path -split ';') -notcontains $bin) { $env:Path += ';' + $bin }
    }
}

# The app opens port 8787 unless its own settings name another server. The Start
# menu doesn't pass it an XDG_CONFIG_HOME set only in this session, so both
# places it reads get one.
function Set-AppServer {
    foreach ($directory in @($env:XDG_CONFIG_HOME, (Join-Path $env:USERPROFILE '.config'))) {
        if (-not $directory) { continue }
        $file = Join-Path $directory 'patterm-shell\config.json'
        if (Test-Path -LiteralPath $file) { continue }
        [void](New-Item -ItemType Directory -Path (Split-Path $file) -Force)
        # Without a byte order mark, which the app would reject.
        [IO.File]::WriteAllText($file, "{`"server_url`":`"http://127.0.0.1:$servicePort`"}`n", (New-Object Text.UTF8Encoding $false))
    }
}

# The earlier, Electron-based Patterm, while it runs from this directory.
function Get-EarlierProcess {
    $prefix = $InstallRoot + '\'
    return @(Get-CimInstance Win32_Process -Filter "Name = 'Patterm.exe' OR Name = 'electron.exe'" | Where-Object {
        $_.ExecutablePath -and $_.ExecutablePath.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)
    })
}

function Test-PortInUse([int]$Port) {
    $client = New-Object Net.Sockets.TcpClient
    try { return $client.ConnectAsync('127.0.0.1', $Port).Wait(2000) -and $client.Connected }
    catch { return $false }
    finally { $client.Dispose() }
}

function Wait-Healthy {
    $deadline = [DateTime]::UtcNow.AddSeconds($healthTimeout)
    while ([DateTime]::UtcNow -lt $deadline) {
        try {
            $response = Invoke-WebRequest -UseBasicParsing -Uri "http://127.0.0.1:$servicePort/health" -TimeoutSec 2
            if ($response.StatusCode -eq 200) { return }
        } catch { Start-Sleep -Seconds 1 }
        if (-not (Test-ServiceActive)) { break }
    }
    # A start can migrate the databases, so the new version always stays.
    throw "Patterm $releaseVersion is installed, but its service is not healthy. Check $(Join-Path $dataDirectory 'logs\server.log'). The new version is kept because it may have migrated the databases; before going back, restore the pre-upgrade backup set."
}

[void](New-Item -ItemType Directory -Path $versions -Force)
try {
    $lock = [IO.File]::Open((Join-Path $InstallRoot '.install.lock'), [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
} catch { throw 'Another Patterm installer is running; retry when it finishes.' }
$temp = Join-Path ([IO.Path]::GetTempPath()) ('patterm-install-' + [Guid]::NewGuid().ToString('N'))
$staging = Join-Path $versions ('.staging-' + [Guid]::NewGuid().ToString('N'))
$stopped = $false
$switched = $false
$started = $false
$previous = $null
try {
    [void](New-Item -ItemType Directory -Path $temp)
    $previous = Get-CurrentTarget
    $active = Test-ServiceActive
    if ($active -and -not $Update) { throw 'The background service is running; rerun with -Update to replace and restart it.' }
    if ($inApp -and -not $active) { throw 'An in-app update needs the Patterm service running.' }
    $dataDirectory = Get-Setting 'PATTERM_DATA_DIR'
    if (-not $dataDirectory) { $dataDirectory = if ($env:PATTERM_DATA_DIR) { $env:PATTERM_DATA_DIR } else { Join-Path $env:LOCALAPPDATA 'patterm-server' } }
    $servicePort = Get-Setting 'PATTERM_PORT'
    if (-not $servicePort) { $servicePort = if ($env:PATTERM_PORT) { $env:PATTERM_PORT } else { '8787' } }
    if ($servicePort -notmatch '^\d{1,5}$' -or [int]$servicePort -lt 1 -or [int]$servicePort -gt 65535) { throw 'PATTERM_PORT must be between 1 and 65535.' }
    if ((Test-Path -LiteralPath (Join-Path $dataDirectory 'app.db')) -and -not (Test-Path -LiteralPath (Join-Path $dataDirectory '.patterm-rust'))) {
        throw "$dataDirectory holds the data of an earlier, TypeScript-based Patterm, which this version can't take over on Windows. Set PATTERM_DATA_DIR to another directory and retry."
    }
    if (-not $previous) {
        if (Get-EarlierProcess) {
            throw 'The earlier Patterm is running. Quit it, which stops its agents, then rerun this installer. Its data stays where it is, but this version starts without it.'
        }
        if (Test-PortInUse $servicePort) {
            throw "Another program is using port $servicePort. Stop it, or set PATTERM_PORT to another port, then rerun this installer."
        }
    }

    if ($inApp) {
        $releaseVersion = $Version
        $archive = $Package
        $approved = $Sha256
    } else {
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
        if (-not $releaseUrl) {
            $releaseUrl = if ($Version) { "https://github.com/$repo/releases/download/v$Version" } else { "https://github.com/$repo/releases/latest/download" }
        }
        $Manifest = Join-Path $temp 'manifest.json'
        $Signature = "$Manifest.minisig"
        Invoke-WebRequest -UseBasicParsing -Uri "$releaseUrl/manifest.json" -OutFile $Manifest
        Invoke-WebRequest -UseBasicParsing -Uri "$releaseUrl/manifest.json.minisig" -OutFile $Signature
        $details = Get-Content -LiteralPath $Manifest -Raw | ConvertFrom-Json
        $releaseVersion = [string]$details.version
        if ($releaseVersion -notmatch $versionPattern) { throw 'The release manifest has no valid version.' }
        if ($Version -and $Version -ne $releaseVersion) { throw "The manifest is for $releaseVersion, not $Version." }
        $name = if ($details.PSObject.Properties['windows-rust-x64']) { [string]$details.'windows-rust-x64' } else { '' }
        if ($name -cne "patterm-$releaseVersion-windows-x64.zip") { throw "Patterm $releaseVersion has no Windows x64 build." }
        $approved = [string]$details.'windows-rust-x64-sha256'
        $archive = Join-Path $temp $name
        Write-Host "Downloading Patterm $releaseVersion..."
        Invoke-WebRequest -UseBasicParsing -Uri "$releaseUrl/$name" -OutFile $archive
    }
    if ($approved -cnotmatch '^[0-9a-f]{64}$') { throw 'The release manifest has no valid SHA-256.' }
    $name = "patterm-$releaseVersion-windows-x64"
    if ([IO.Path]::GetFileName($archive) -cne "$name.zip") { throw "The package is not $name.zip." }

    $installed = if ($previous) { Get-BuildVersion $current } else { $null }
    if ($installed -and (Test-VersionOlder $releaseVersion $installed)) {
        throw "Patterm $installed is newer than $releaseVersion. Restore that release's matching pre-upgrade backup set before running it."
    }
    if ($installed -eq $releaseVersion) { throw "Patterm $releaseVersion is already installed." }

    if ($previous) {
        # The installed release's own key decides what it may replace itself with.
        Confirm-Release $current $archive $approved $releaseVersion
    } else {
        $minisign = Get-Command minisign.exe -ErrorAction SilentlyContinue
        if ($minisign) { [void](Invoke-Program $minisign.Source @('-q', '-V', '-P', $publicKey, '-m', $Manifest, '-x', $Signature)) }
        else { Write-Host 'minisign is not installed, so the release signature was not checked by a separate program.' }
        if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $approved) { throw "$name.zip does not match the release's SHA-256." }
    }

    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($archive)
    try {
        foreach ($entry in $zip.Entries) {
            $entryName = $entry.FullName.Replace('\', '/')
            if (-not $entryName.StartsWith("$name/", [StringComparison]::Ordinal) -or
                $entryName.Contains(':') -or $entryName -match '(^|/)[^/]*[. ](/|$)' -or
                (($entry.ExternalAttributes -shr 16) -band 0xF000) -eq 0xA000) {
                throw "Unsafe archive entry: $entryName"
            }
        }
    } finally { $zip.Dispose() }
    [IO.Compression.ZipFile]::ExtractToDirectory($archive, $staging)
    $new = Join-Path $staging $name
    foreach ($file in @($binaries | ForEach-Object { "target\release\$_" }) + @('BUILD', 'dist\renderer\index.html', 'scripts\minisign.pub', 'scripts\install-release.ps1')) {
        if (-not (Test-Path -LiteralPath (Join-Path $new $file) -PathType Leaf)) { throw "The package is missing $file." }
    }
    if ((Get-BuildVersion $new) -ne $releaseVersion) { throw 'The package BUILD does not name the release version.' }
    # Checked again under the key the package itself carries.
    Confirm-Release $new $archive $approved $releaseVersion
    if (Test-Path -LiteralPath (Join-Path $dataDirectory 'app.db')) {
        # Reads only: refuses a database that a newer build has migrated.
        [void](Invoke-Program (Join-Path $new 'target\release\patterm-server.exe') @('migrate:status') @{ PATTERM_DATA_DIR = $dataDirectory })
    }

    $target = Join-Path $versions $releaseVersion
    if (Test-Path -LiteralPath $target) {
        if (Test-InUse $target) { throw "$target is still used by a running process." }
        Remove-Item -LiteralPath $target -Recurse -Force
    }
    Move-Item -LiteralPath $new -Destination $target

    if ($active) {
        $stopped = $true
        if ((Invoke-Service $current 'stop') -ne 0) { throw 'The running service could not be stopped.' }
    }
    if (-not (Test-Path -LiteralPath $dataDirectory)) { [void](New-Item -ItemType Directory -Path $dataDirectory -Force) }
    $marker = Join-Path $dataDirectory '.patterm-rust'
    if (-not (Test-Path -LiteralPath $marker)) { [IO.File]::WriteAllText($marker, "rust-release`n") }
    Write-Settings $target $dataDirectory $temp
    foreach ($entry in @($launcher, $shortcutPath)) {
        if (Test-Path -LiteralPath $entry) { Copy-Item -LiteralPath $entry -Destination $temp }
    }
    $switched = $true
    Set-Current $target
    Install-Launcher
    $command = '"' + (Join-Path $current 'target\release\patterm-service.exe') + '" run'
    if (-not (Test-Path -LiteralPath $runKey)) { [void](New-Item -Path $runKey -Force) }
    Set-ItemProperty -LiteralPath $runKey -Name 'Patterm' -Value $command
    if (-not $previous -and $servicePort -ne '8787') { Set-AppServer }

    # A start can migrate the databases, so nothing switches back after it.
    $started = $true
    if ((Invoke-Service $current 'start') -ne 0) { throw "The service did not start. Check $(Join-Path $dataDirectory 'logs\server.log')." }
    Wait-Healthy

    if ($inApp) {
        foreach ($file in @($Package, $Manifest, $Signature)) { Remove-Item -LiteralPath $file -Force -ErrorAction SilentlyContinue }
    }
    foreach ($directory in @(Get-ChildItem -LiteralPath $versions -Directory -Force)) {
        $path = $directory.FullName
        if ($path -eq $target -or $path -eq $previous) { continue }
        # The earlier Patterm's versions aren't this installer's to remove.
        if (Test-Path -LiteralPath (Join-Path $path 'Patterm.cmd')) { continue }
        if (Test-InUse $path) { Write-Host "Kept ${path}: a running process still uses it."; continue }
        Remove-Item -LiteralPath $path -Recurse -Force -ErrorAction SilentlyContinue
    }
    Write-Host "Patterm $releaseVersion is installed in $target and running at http://127.0.0.1:$servicePort/."
} catch {
    if (-not $started -and ($switched -or $stopped)) {
        # Nothing of the new version ran yet, so the previous one comes back.
        if ($switched) {
            if ($previous) { Set-Current $previous } elseif (Get-CurrentTarget) { [IO.Directory]::Delete($current) }
            foreach ($entry in @($launcher, $shortcutPath)) {
                $saved = Join-Path $temp ([IO.Path]::GetFileName($entry))
                if (Test-Path -LiteralPath $saved) { Copy-Item -LiteralPath $saved -Destination $entry -Force }
                elseif (Test-Path -LiteralPath $entry) { Remove-Item -LiteralPath $entry -Force }
            }
        }
        if ($switched -and (Test-Path -LiteralPath "$settings.previous")) { Copy-Item -LiteralPath "$settings.previous" -Destination $settings -Force }
        if ($stopped) { [void](Invoke-Service $current 'start') }
    }
    throw
} finally {
    foreach ($directory in @($temp, $staging)) {
        if (Test-Path -LiteralPath $directory) { Remove-Item -LiteralPath $directory -Recurse -Force -ErrorAction SilentlyContinue }
    }
    $lock.Dispose()
    # `irm ... | iex` runs this in the person's own session.
    Set-StrictMode -Off
}
