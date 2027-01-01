<#
phpxe-desktop's installer for Windows: one command from nothing to a working phpxe-desktop and xe-market.

  irm https://raw.githubusercontent.com/acidtumbleweed/phpxe-desktop/main/install.ps1 | iex
  & ([scriptblock]::Create((irm https://raw.githubusercontent.com/acidtumbleweed/phpxe-desktop/main/install.ps1))) -Dev

1. The WebView2 runtime apps draw their windows with (Microsoft Edge's engine): part of Windows 11 and of Windows 10
   with Edge; when it's missing, Microsoft's Evergreen bootstrapper installs it (asks for your permission).
2. The phpxe-desktop command: the release file for this computer, sha256-checked, installs itself in
   %LOCALAPPDATA%\phpxe-desktop\bin and puts that folder on your PATH (new terminals see it).
3. xe-market, the app store for phpxe-desktop apps, xe-control, phpxe-desktop's control panel (updates, settings for
   app windows, PHP), and xe-widget, the board for apps' widgets (it doesn't start by itself: turn that on in its
   Settings): checked against their publisher's keys, then added to your Start Menu. One without a Windows release yet
   is skipped. Install more apps from xe-market.
4. With -Dev (or yes when asked): what making apps needs, through winget: Git, Rust (rustup) and the Visual Studio
   Build Tools (the C++ workload, for building phpxe-desktop itself). PHP for running apps while you make them comes
   from phpxe-desktop (phpxe-desktop runtime fetch), Composer from getcomposer.org.

Options: -Dev | -NoDev       tools for making apps (asked when there's a terminal, else no)
         -NoMarket           no xe-market (and no xe-control or xe-widget)
         -NoControl          no xe-control
         -NoWidget           no xe-widget
         -NoDeps             don't install WebView2 or winget packages (say what's missing instead)
         -Version v0.5.34    that phpxe-desktop release instead of the latest
         -System             phpxe-desktop for everyone in Program Files (an administrator's PowerShell)
         -Yes                no questions (the defaults: no -Dev)
Running it again is safe: it updates phpxe-desktop, xe-market, xe-control and xe-widget and skips what's there.
#>
[CmdletBinding()]
param(
    [switch]$Dev,
    [switch]$NoDev,
    [switch]$NoMarket,
    [switch]$NoControl,
    [switch]$NoWidget,
    [switch]$NoDeps,
    [string]$Version = '',
    [switch]$System,
    [switch]$Yes
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'  # Invoke-WebRequest is many times slower while it draws a progress bar
# Windows PowerShell 5.1 starts with TLS 1.0/1.1 allowed and nothing newer; GitHub speaks TLS 1.2 and up.
try { [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12 } catch { }

$repo = 'acidtumbleweed/phpxe-desktop'
$marketRepo = 'acidtumbleweed/xe-market'
$controlRepo = 'acidtumbleweed/xe-control'
$widgetRepo = 'acidtumbleweed/xe-widget'
# xe-market's and xe-control's publisher keys (main, backup): their downloads must be signed by one of them (or by a
# key one vouches for). Pinned in xe-market's own settings too, so it trusts its own updates from the same publisher.
$marketKeys = @(
    'a691a0359ebc16447cc4d515aaae7cdacd975dac9879ca2dcb6aca55b680cb65'  # main
    '262f6be98880bbfe4cb7989ef591baaf91a5d389d44825935d228fd8b6aaec9b'  # backup (kept offline)
)
# Microsoft's Evergreen bootstrapper for the WebView2 runtime (a small installer that downloads the runtime).
$webView2Bootstrapper = 'https://go.microsoft.com/fwlink/p/?LinkId=2124703'
$webView2Clients = @(
    'HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
    'HKLM:\SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
    'HKCU:\Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
)
$stopped = 'phpxe-desktop installer: stopped'

function Bold([string]$Text) { Write-Host ''; Write-Host $Text -ForegroundColor White }
function Note([string]$Text) { Write-Host "  $Text" }
function Fail([string]$Text) {
    Write-Host ''
    Write-Host $Text -ForegroundColor Red
    # Never `exit`: run through `irm | iex` that would close the person's PowerShell window.
    throw $stopped
}

# A question on the console; no for -Yes and when nobody's there to answer.
function Ask([string]$Question) {
    if ($Yes) { return $false }
    if (-not [Environment]::UserInteractive -or [Console]::IsInputRedirected) { return $false }
    try {
        $answer = Read-Host "$Question [y/N]"
    } catch {
        return $false
    }
    return ($answer -match '^[Yy]')
}

function Get-ArchName {
    $arch = $env:PROCESSOR_ARCHITEW6432
    if (-not $arch) { $arch = $env:PROCESSOR_ARCHITECTURE }
    switch ($arch) {
        'AMD64' { return 'x86_64' }
        'ARM64' { return 'arm64' }
        default { return $arch }
    }
}

function Test-Admin {
    $id = [Security.Principal.WindowsIdentity]::GetCurrent()
    return ([Security.Principal.WindowsPrincipal]$id).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

# The WebView2 runtime's version from Edge Update's registry entries, or $null.
function Get-WebView2Version {
    foreach ($key in $webView2Clients) {
        $pv = (Get-ItemProperty -Path $key -Name pv -ErrorAction SilentlyContinue).pv
        if ($pv -and $pv -ne '0.0.0.0') { return $pv }
    }
    return $null
}

# A release file into $work; $null when the release has no such file.
function Fetch([string]$From, [string]$Name, [string]$Tag = '') {
    $url = if ($Tag) { "https://github.com/$From/releases/download/$Tag/$Name" } else { "https://github.com/$From/releases/latest/download/$Name" }
    $to = Join-Path $work $Name
    try {
        Invoke-WebRequest -Uri $url -OutFile $to -UseBasicParsing
    } catch {
        return $null
    }
    # A file this script downloads carries no mark of the web, but a copy that got one would be refused by SmartScreen.
    try { Unblock-File -Path $to -ErrorAction SilentlyContinue } catch { }
    return $to
}

# Whether a file matches its .sha256 (the first word of the file's first line).
function Test-Sha256([string]$File, [string]$SumFile) {
    $line = (Get-Content -Path $SumFile -TotalCount 1)
    if (-not $line) { return $false }
    $want = ($line.Trim() -split '\s+')[0].ToLowerInvariant()
    $have = (Get-FileHash -Path $File -Algorithm SHA256).Hash.ToLowerInvariant()
    return ($want -eq $have)
}

# A program's output, stdout and stderr together, as lines of text; its exit code is left in $LASTEXITCODE. Under
# $ErrorActionPreference Stop, a line a program writes to stderr (phpxe-desktop's "Downloading ..." progress) would end
# the script as an error the moment 2>&1 turned it into an error record: in this function it's a line like any other.
function Lines([string]$Exe, [string[]]$Arguments) {
    $ErrorActionPreference = 'Continue'
    $lines = @(& $Exe @Arguments 2>&1 | ForEach-Object { if ($_ -is [System.Management.Automation.ErrorRecord]) { "$($_.Exception.Message)" } else { "$_" } })
    return ,$lines
}

# Runs a program, shows its output indented, and gives back its exit code.
function Run([string]$Exe, [string[]]$Arguments) {
    $lines = Lines $Exe $Arguments
    $code = $LASTEXITCODE
    foreach ($l in $lines) { Note $l }
    return $code
}

function Install-WebView2 {
    Bold '1. WebView2 (app windows)'
    $have = Get-WebView2Version
    if ($have) {
        Note "The WebView2 runtime is here ($have)."
        return
    }
    if ($NoDeps) {
        Note 'Missing: the WebView2 runtime. Apps need it for their windows: https://developer.microsoft.com/microsoft-edge/webview2/'
        return
    }
    Note 'The WebView2 runtime is missing: downloading its installer from Microsoft...'
    $setup = Join-Path $work 'MicrosoftEdgeWebview2Setup.exe'
    try {
        Invoke-WebRequest -Uri $webView2Bootstrapper -OutFile $setup -UseBasicParsing
    } catch {
        Note "It couldn't be downloaded ($($_.Exception.Message)). Install it from https://developer.microsoft.com/microsoft-edge/webview2/ and run this again."
        return
    }
    try { Unblock-File -Path $setup -ErrorAction SilentlyContinue } catch { }
    Note 'Installing it (Windows may ask for your permission)...'
    $p = Start-Process -FilePath $setup -ArgumentList '/silent', '/install' -Wait -PassThru
    if ($p.ExitCode -ne 0 -or -not (Get-WebView2Version)) {
        Note "It didn't install (code $($p.ExitCode)). Install it from https://developer.microsoft.com/microsoft-edge/webview2/ and run this again; apps can't open windows without it."
    } else {
        Note "WebView2 $(Get-WebView2Version) is here."
    }
}

function Install-PhpxeDesktop {
    Bold '2. phpxe-desktop'
    $asset = "phpxe-desktop-windows-$arch.exe"
    $shown = if ($tag) { $tag } else { 'the latest release' }
    $script:bin = if ($System) { Join-Path $env:ProgramFiles 'phpxe-desktop\bin' } else { Join-Path $env:LOCALAPPDATA 'phpxe-desktop\bin' }
    $script:pxd = Join-Path $bin 'phpxe-desktop.exe'
    $setupArgs = @('setup')
    if ($System) { $setupArgs += '--system' }
    $sum = Fetch $repo "$asset.sha256" $tag
    if (-not $sum) { Fail "Couldn't download $asset.sha256 from github.com/$repo." }
    if ((Test-Path $pxd) -and (Test-Sha256 $pxd $sum)) {
        # That release's very file is in place (put there by hand, or by an earlier run): nothing to download or
        # swap. Its own setup still checks the PATH and the Start Menu entry, without replacing the file (an antivirus
        # holding a freshly written copy fails that swap, and there was nothing to swap).
        $code = Run $pxd $setupArgs
        if ($code -ne 0) { Fail "phpxe-desktop's setup didn't finish (code $code)." }
    } else {
        Note "Downloading $asset ($shown)..."
        $file = Fetch $repo $asset $tag
        if (-not $file) { Fail "Couldn't download $asset from github.com/$repo." }
        if (-not (Test-Sha256 $file $sum)) { Fail "The download doesn't match its checksum: not installing it." }
        $code = Run $file $setupArgs
        if ($code -ne 0) { Fail "phpxe-desktop's setup didn't finish (code $code)." }
        if (-not (Test-Path $pxd)) { Fail "phpxe-desktop isn't at $pxd after its setup." }
    }
    # setup put the folder on the user's PATH for new terminals; this one gets it now.
    if (($env:Path -split ';') -notcontains $bin) { $env:Path = "$bin;$env:Path" }
}

# One app from its repository's latest release, checked against the publisher's keys, installed for you.
function Install-App([string]$Label, [string]$From, [string]$Prefix) {
    $name = "$Prefix-windows-$arch.exe"
    $file = Fetch $From $name
    if (-not $file) {
        Note "$Label has no Windows release yet: skipped (run this again later)."
        return
    }
    if ($marketKeys.Count -gt 0) {
        $sig = Fetch $From "$name.sig"
        if (-not $sig) { Fail "$Label's signature couldn't be downloaded: not installing it." }
        $verified = $false
        foreach ($key in $marketKeys) {
            Lines $pxd @('verify', $file, '--public', $key) | Out-Null
            if ($LASTEXITCODE -eq 0) { $verified = $true; break }
        }
        if (-not $verified) { Fail "$Label's download isn't signed by its publisher's keys: not installing it." }
        Note "$Label is signed by its publisher: checked."
    } else {
        $sum = Fetch $From "$name.sha256"
        if ($sum -and -not (Test-Sha256 $file $sum)) { Fail "$Label's download doesn't match its checksum." }
    }
    $code = Run $file @('--install')
    if ($code -ne 0) { Note "$Label didn't install (code $code)." }
}

function Install-Apps {
    Bold '3. xe-market, xe-control and xe-widget'
    Install-App 'xe-market' $marketRepo 'xe-market'
    # xe-control: phpxe-desktop's control panel (updates, settings for app windows, PHP). Comes with xe-market, which
    # keeps both up to date and never uninstalls them.
    if (-not $NoControl) { Install-App 'xe-control' $controlRepo 'xe-control' }
    # xe-widget: the board apps put widgets on, a core part of phpxe-desktop. Installed, never started by itself here:
    # starting it with the computer is the person's choice (its Settings).
    if (-not $NoWidget) { Install-App 'xe-widget' $widgetRepo 'xe-widget' }
    # xe-market trusts its own and xe-control's updates from the keys this installer checked.
    $data = Join-Path $env:APPDATA 'com.acidtumbleweed.xemarket'
    $settings = Join-Path $data 'settings.json'
    if ($marketKeys.Count -gt 0 -and -not (Test-Path $settings) -and (Test-Path (Join-Path $bin 'xe-market.cmd'))) {
        New-Item -ItemType Directory -Path $data -Force | Out-Null
        $keys = ($marketKeys | ForEach-Object { "`"$_`"" }) -join ', '
        $json = "{`"keys`": {`"com.acidtumbleweed.xemarket`": [$keys], `"com.acidtumbleweed.xecontrol`": [$keys], `"com.acidtumbleweed.xewidget`": [$keys]}}`n"
        [IO.File]::WriteAllText($settings, $json, (New-Object Text.UTF8Encoding($false)))
    }
}

# A winget package, when winget is here and -NoDeps isn't given.
function Install-Winget([string]$Id, [string]$Label, [string[]]$Extra = @()) {
    $args = @('install', '--id', $Id, '--exact', '--silent', '--accept-package-agreements', '--accept-source-agreements') + $Extra
    Note "Installing $Label (winget install $Id)..."
    Lines 'winget' $args | Out-Null
    switch ($LASTEXITCODE) {
        0 { Note "$Label is here." }
        -1978335189 { Note "$Label was already here." }  # APPINSTALLER_CLI_ERROR_UPDATE_NOT_APPLICABLE: nothing to do
        -1978335135 { Note "$Label was already here." }  # APPINSTALLER_CLI_ERROR_PACKAGE_ALREADY_INSTALLED
        default { Note "$Label couldn't be installed (winget said $LASTEXITCODE): run `winget install $Id` yourself." }
    }
}

function Install-DevTools {
    Bold '4. Tools for making apps'
    if ($NoDeps) {
        Note 'Skipped (-NoDeps): they would be winget install Git.Git, Rustlang.Rustup and Microsoft.VisualStudio.2022.BuildTools (the C++ workload).'
    } elseif (-not (Get-Command winget -ErrorAction SilentlyContinue)) {
        Note 'winget (App Installer from the Microsoft Store) is missing, so Git, Rust and the Build Tools are left to you.'
    } else {
        Install-Winget 'Git.Git' 'Git'
        # Rust's Windows toolchain links with the Visual Studio C++ tools (Rust on Windows uses MSVC).
        Install-Winget 'Microsoft.VisualStudio.2022.BuildTools' 'Visual Studio Build Tools (C++)' @('--override', '--quiet --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended')
        Install-Winget 'Rustlang.Rustup' 'Rust (rustup)'
    }
    # PHP to run apps while making them: a static one from the runtimes index, registered for `phpxe-desktop run`.
    # Judged by the php.exe itself, not the list: an antivirus that took the file leaves the folder and the entry.
    $store = Join-Path $env:APPDATA 'phpxe-desktop\runtimes'
    foreach ($d in @(Get-ChildItem -Path $store -Directory -ErrorAction SilentlyContinue)) {
        if (-not (Get-ChildItem -Path $d.FullName -Filter php.exe -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1)) {
            Note "The PHP in $($d.FullName) is gone (an antivirus took it?): removing the rest, fetching it again."
            Remove-Item -Path $d.FullName -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
    $php = Get-ChildItem -Path $store -Filter php.exe -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($php) {
        Note "PHP for running apps: $($php.FullName)"
    } else {
        Note 'Downloading a static PHP for running apps (phpxe-desktop runtime fetch)...'
        $code = Run $pxd @('runtime', 'fetch')
        if ($code -ne 0) { Note 'It could not be fetched now: phpxe-desktop runtime fetch later.' }
        $php = Get-ChildItem -Path $store -Filter php.exe -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
    }
    # Registered for `phpxe-desktop run` (the store alone is for bundling). -not binds before -match: compare first.
    if ($php -and (((Lines $pxd @('runtime', 'list')) -join "`n") -notmatch 'default')) {
        Run $pxd @('runtime', 'add', $php.FullName) | Out-Null
    }
    # A composer command that answers is kept; one whose PHP went missing (its .cmd names a php.exe that's gone) is
    # set up again.
    $have = if (Get-Command composer -ErrorAction SilentlyContinue) { (Lines 'composer' @('--version')) -join "`n" } else { '' }
    if ($have -match 'Composer version') {
        Note "Composer is here: $(($have -split "`n")[0])"
    } elseif ($php) {
        $installer = Join-Path $work 'composer-setup.php'
        $sigFile = Join-Path $work 'installer.sig'
        $expected = ''
        try {
            # Both to files: Invoke-WebRequest's .Content is bytes, not text, for a file served as anything but text.
            Invoke-WebRequest -Uri 'https://composer.github.io/installer.sig' -OutFile $sigFile -UseBasicParsing
            Invoke-WebRequest -Uri 'https://getcomposer.org/installer' -OutFile $installer -UseBasicParsing
            $expected = ([IO.File]::ReadAllText($sigFile)).Trim().ToLowerInvariant()
        } catch { }
        $actual = if (Test-Path $installer) { (Get-FileHash -Path $installer -Algorithm SHA384).Hash.ToLowerInvariant() } else { '' }
        if ($expected -and $actual -eq $expected) {
            Lines $php.FullName @($installer, '--quiet', "--install-dir=$bin", '--filename=composer') | Out-Null
            # composer.phar runs through the same PHP from a .cmd shim beside the other commands.
            $shim = "@echo off`r`n`"$($php.FullName)`" `"$bin\composer`" %*`r`n"
            try {
                [IO.File]::WriteAllText((Join-Path $bin 'composer.cmd'), $shim)
                Note "Composer: $bin\composer.cmd"
            } catch {
                Note "Composer's command couldn't be written ($($_.Exception.Message)): is $bin guarded by your antivirus?"
            }
        } else {
            Note "Composer's installer didn't match its checksum: skipped (see getcomposer.org)."
        }
    } else {
        Note 'No PHP yet, so no Composer: phpxe-desktop runtime fetch, then get Composer from getcomposer.org.'
    }
}

function Main {
    if ($env:OS -ne 'Windows_NT') { Fail 'This installer is for Windows; on Linux use install.sh.' }
    $script:arch = Get-ArchName
    if ($arch -ne 'x86_64') { Fail "There's no phpxe-desktop for $arch Windows yet (x86_64 only)." }
    if ($System -and -not (Test-Admin)) { Fail '-System installs for everyone: run this in a PowerShell opened as administrator.' }
    $script:tag = ''
    if ($Version) { $script:tag = if ($Version -like 'v*') { $Version } else { "v$Version" } }
    $wantDev = $Dev
    if (-not $Dev -and -not $NoDev) {
        $wantDev = Ask 'Also install the tools for making apps (Git, Rust, the Visual Studio Build Tools, a PHP)?'
    }

    $script:work = Join-Path ([IO.Path]::GetTempPath()) ('phpxe-install-' + [IO.Path]::GetRandomFileName())
    New-Item -ItemType Directory -Path $work | Out-Null
    try {
        Install-WebView2
        Install-PhpxeDesktop
        if (-not $NoMarket) { Install-Apps }
        if ($wantDev) { Install-DevTools }
    } finally {
        Remove-Item -Path $work -Recurse -Force -ErrorAction SilentlyContinue
    }

    Bold 'Done.'
    $v = (Lines $pxd @('version')) | Select-Object -First 1
    Note "phpxe-desktop: $v"
    if (-not $NoMarket -and (Test-Path (Join-Path $bin 'xe-market.cmd'))) {
        Note 'Open xe-market from the Start Menu (or run xe-market) to install apps.'
    }
    if (-not $NoMarket -and -not $NoControl -and (Test-Path (Join-Path $bin 'xe-control.cmd'))) {
        Note 'xe-control (in the Start Menu) updates phpxe-desktop and changes settings for app windows.'
    }
    if (-not $NoMarket -and -not $NoWidget -and (Test-Path (Join-Path $bin 'xe-widget.cmd'))) {
        Note "xe-widget shows apps' widgets on a board; to have it start with your computer, turn that on in its Settings."
    }
    Note "New terminals have $bin on the PATH: type phpxe-desktop there. Start with phpxe-desktop doctor."
    if ($wantDev) { Note 'Make your first app: phpxe-desktop new my-app; cd my-app; phpxe-desktop run .' }
}

try {
    Main
} catch {
    if ($_.Exception.Message -ne $stopped) {
        Write-Host ''
        Write-Host "The installer stopped: $($_.Exception.Message)" -ForegroundColor Red
        Write-Host $_.ScriptStackTrace -ForegroundColor DarkGray
    }
    # A saved copy run as a script reports failure; through `irm | iex` there's nothing to exit.
    if ($MyInvocation.MyCommand.Path) { exit 1 }
}
