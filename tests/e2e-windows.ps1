<#
End-to-end check of the launcher on Windows (CI runs it on windows-latest with the PHP it downloads): the tool's own
commands, a runtime packed from a php.exe, a console app made, built, run, installed (installed.json, the .cmd
command), stopped and uninstalled, and the tool's own setup. With -Gui (the window launcher, built with the gui
feature): a window app is built and started, its window and page checked, it's stopped through the control channel,
then installed (its file type's registry entries checked) and uninstalled.

    tests\e2e-windows.ps1 -Launcher launcher\target\release\phpxe-desktop.exe -Php C:\php\php.exe [-Gui launcher\target\gui\release\phpxe-desktop.exe]
#>
param(
    [Parameter(Mandatory = $true)][string]$Launcher,
    [Parameter(Mandatory = $true)][string]$Php,
    [string]$Gui = ''
)
$ErrorActionPreference = 'Continue'
$script:passed = 0
$script:code = 0
$Launcher = (Resolve-Path $Launcher).Path
$Php = (Resolve-Path $Php).Path

function Check([string]$Name, [bool]$Condition, [string]$Detail = '') {
    if ($Condition) {
        $script:passed++
        Write-Host "ok  $Name"
    } else {
        Write-Host "FAIL $Name"
        if ($Detail) { Write-Host $Detail }
        exit 1
    }
}

# Runs a program with arguments; its output (both streams) comes back, its exit code is left in $code.
function Run([string]$Exe, [string[]]$Arguments) {
    $out = & $Exe @Arguments 2>&1 | Out-String
    $script:code = $LASTEXITCODE
    return $out
}

$work = Join-Path $env:TEMP "pxd-e2e-$PID"
New-Item -ItemType Directory -Force -Path $work | Out-Null

# region The tool
$out = Run $Launcher @('version')
Check 'version' (($code -eq 0) -and ($out -match 'phpxe-desktop \d+\.\d+\.\d+ \(console launcher')) $out

$out = Run $Launcher @('info', '--json')
Check 'info --json runs' ($code -eq 0) $out
$info = $out | ConvertFrom-Json
Check 'info names the Windows target' ($info.target -eq 'x86_64-windows') $out
Check 'info has no video packages to install' ($info.video.lacking.Count -eq 0) $out

$out = Run $Launcher @('doctor')
$ptyOut = Run $Launcher @('pty', '--cols', '80', '--rows', '24', '--', 'cmd.exe', '/c', 'echo pty-ok')
Check 'pty runs a program in a pseudo-console' (($code -eq 0) -and ($ptyOut -match 'pty-ok')) $ptyOut
$ptyFile = Join-Path $work 'pty.out'
$null = Run $Launcher @('pty', '--out', $ptyFile, '--', 'cmd.exe', '/c', 'echo to-file')
Check 'pty --out appends what the program prints to a file' ((Test-Path $ptyFile) -and ((Get-Content $ptyFile -Raw) -match 'to-file')) ''
$ptyOut = Run $Launcher @('pty', '--', 'cmd.exe', '/c', 'exit 7')
Check 'pty ends with the program''s exit code' ($code -eq 7) "code=$code $ptyOut"
Check 'doctor runs' ($out -match 'phpxe-desktop') $out
# endregion

# region A runtime from php.exe
$out = Run $Launcher @('runtime', 'pack', $Php, '--name', 'e2e-win')
Check 'runtime pack php.exe' (($code -eq 0) -and ($out -match 'Packed PHP 8\.')) $out
$out = Run $Launcher @('runtime', 'list')
Check 'runtime list shows it' ($out -match 'e2e-win') $out
# endregion

# region A console app: new, build, run
$app = Join-Path $work 'notes'
$out = Run $Launcher @('new', $app, '--template', 'console')
Check 'new --template console' (($code -eq 0) -and (Test-Path (Join-Path $app 'phpxe-desktop.json'))) $out

$out = Run $Launcher @('build', $app, '--runtime', 'e2e-win')
$exe = Join-Path $app 'dist\notes.exe'
Check 'build makes dist\notes.exe' (($code -eq 0) -and (Test-Path $exe)) $out

$out = Run $exe @('add', 'buy milk')
Check 'the built app runs (add)' ($code -eq 0) $out
$out = Run $exe @('list')
Check 'the built app runs (list)' (($code -eq 0) -and ($out -match 'buy milk')) $out
$out = Run $exe @('--phpxe-help')
Check 'the launcher options of a console app' ($out -match 'phpxe') $out
# endregion

# region A window app (the GUI launcher): build, start, the window, the page, stop, install with a file type
if ($Gui) {
    $Gui = (Resolve-Path $Gui).Path
    $out = Run $Gui @('version')
    Check 'the window launcher runs from a console' (($code -eq 0) -and ($out -match 'phpxe-desktop \d+\.\d+\.\d+') -and ($out -notmatch 'console launcher')) $out
    $out = Run $Gui @('doctor')
    Check 'doctor finds WebView2' ($out -match 'ok WebView2 \d') $out

    $sapp = Join-Path $work 'smoke'
    New-Item -ItemType Directory -Force -Path (Join-Path $sapp 'public') | Out-Null
    $manifest = '{ "id": "com.example.smoke", "name": "Smoke", "version": "0.1.0", "docroot": "public", "entry": "public/index.php", "window": { "width": 640, "height": 4000 }, "build": { "mode": "bundled" }, "install": { "types": [{ "mime": "application/x-smoke", "glob": "*.smoke", "comment": "Smoke file" }], "openUrl": "/open?file={path}" } }'
    Set-Content -Path (Join-Path $sapp 'phpxe-desktop.json') -Value $manifest -Encoding ascii
    $page = '<!doctype html><html><head><title>Smoke OK</title></head><body><h1>Smoke</h1><p><?= PHP_VERSION ?></p></body></html>'
    Set-Content -Path (Join-Path $sapp 'public\index.php') -Value $page -Encoding ascii
    $out = Run $Gui @('build', $sapp, '--runtime', 'e2e-win')
    $sexe = Get-ChildItem (Join-Path $sapp 'dist') -Filter *.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    Check 'build makes a window app' (($code -eq 0) -and ($null -ne $sexe)) $out

    $run = Join-Path $env:LOCALAPPDATA 'phpxe-desktop\run'
    $before = @(Get-ChildItem $run -Filter *.control -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName })
    $p = Start-Process -FilePath $sexe.FullName -PassThru
    # The window shows once the page has started arriving, and its title follows the page's <title>.
    $title = ''
    for ($i = 0; $i -lt 60 -and $title -ne 'Smoke OK'; $i++) {
        Start-Sleep -Milliseconds 500
        if ($p.HasExited) { break }
        $p.Refresh()
        $title = $p.MainWindowTitle
    }
    Check 'the window app shows its window' ((-not $p.HasExited) -and ($title -ne '')) "title='$title' exited=$($p.HasExited) code=$($p.ExitCode)"
    Check 'the window shows the page' ($title -eq 'Smoke OK') "title='$title'"
    # The manifest asks for 4000 pixels of height: the window is cut to the screen's work area (above the taskbar).
    Add-Type -AssemblyName System.Windows.Forms
    Add-Type -Namespace Pxd -Name Win -MemberDefinition '[StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; } [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);'
    $rect = New-Object Pxd.Win+RECT
    $p.Refresh()
    [void][Pxd.Win]::GetWindowRect($p.MainWindowHandle, [ref]$rect)
    $area = [System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea
    $fits = ($rect.Bottom -gt $rect.Top) -and ($rect.Top -ge $area.Top - 12) -and ($rect.Bottom -le $area.Bottom + 12)
    Check 'a window taller than the screen is cut to the work area' $fits "window $($rect.Left),$($rect.Top) to $($rect.Right),$($rect.Bottom); work area $($area.Left),$($area.Top) to $($area.Right),$($area.Bottom)"
    $control = Get-ChildItem $run -Filter *.control -ErrorAction SilentlyContinue | Where-Object { ($before -notcontains $_.FullName) -and ((Get-Content $_.FullName) -contains "$($p.Id)") } | Select-Object -First 1
    Check 'the app writes its control file' ($null -ne $control) ((Get-ChildItem $run -ErrorAction SilentlyContinue | Out-String))
    $out = Run $Launcher @('stop', 'com.example.smoke')
    Check 'stop asks it to quit' ($out -match 'stopped \(1 asked') $out
    $ended = $p.WaitForExit(15000)
    Check 'the window app ends on app.quit' ($ended -and ($p.ExitCode -eq 0)) "ended=$ended code=$($p.ExitCode)"

    # The hand-over: an app file whose launcher is older than the installed command runs through that command.
    $hbin = Join-Path $env:LOCALAPPDATA 'phpxe-desktop\bin'
    $hcmd = Join-Path $hbin 'phpxe-desktop.exe'
    $hadCmd = Test-Path $hcmd
    if (-not $hadCmd) {
        New-Item -ItemType Directory -Force -Path $hbin | Out-Null
        Copy-Item $Gui $hcmd
    }
    $ver = ((Run $Gui @('version')) -replace '(?s).*?phpxe-desktop (\d+)\.(\d+)\.\d+.*', '$1.$2.0')
    $env:PHPXE_HANDOVER_OWN = $ver
    $p = Start-Process -FilePath $sexe.FullName -PassThru
    $child = $null
    for ($i = 0; $i -lt 60 -and $null -eq $child; $i++) {
        Start-Sleep -Milliseconds 500
        $child = Get-CimInstance Win32_Process -Filter "ParentProcessId = $($p.Id)" -ErrorAction SilentlyContinue | Where-Object { $_.CommandLine -match '--phpxe-run-file' } | Select-Object -First 1
        if ($p.HasExited) { break }
    }
    Remove-Item Env:PHPXE_HANDOVER_OWN
    Check 'an app file with an older launcher runs through the installed command' ($null -ne $child) "own=$ver exited=$($p.HasExited) children: $((Get-CimInstance Win32_Process -Filter "ParentProcessId = $($p.Id)" -ErrorAction SilentlyContinue | ForEach-Object { $_.CommandLine }) -join ' | ')"
    $htitle = ''
    if ($null -ne $child) {
        $cp = Get-Process -Id $child.ProcessId -ErrorAction SilentlyContinue
        for ($i = 0; $i -lt 60 -and $htitle -ne 'Smoke OK' -and $null -ne $cp; $i++) {
            Start-Sleep -Milliseconds 500
            $cp.Refresh()
            $htitle = $cp.MainWindowTitle
        }
    }
    Check 'the handed-over app shows its window' ($htitle -eq 'Smoke OK') "title='$htitle'"
    $out = Run $Launcher @('stop', 'com.example.smoke')
    $ended = $p.WaitForExit(15000)
    Check 'the handed-over app ends with its window' $ended "ended=$ended"
    if (-not $hadCmd) { Remove-Item $hcmd -Force -ErrorAction SilentlyContinue }

    # Installing a window app registers its file types with this user's classes; uninstalling takes them back.
    $out = Run $sexe.FullName @('--install')
    $sbase = Join-Path $env:LOCALAPPDATA 'phpxe-desktop\apps\com.example.smoke'
    Check '--install installs the window app' (($code -eq 0) -and (Test-Path (Join-Path $sbase 'installed.json')) -and (Test-Path (Join-Path $sbase 'smoke.exe'))) $out
    $rec = Get-Content (Join-Path $sbase 'installed.json') -Raw | ConvertFrom-Json
    Check 'installed.json records the registry entries' (@($rec.registry).Count -eq 2) ($rec.registry | Out-String)
    $ext = Get-ItemProperty 'HKCU:\Software\Classes\.smoke' -ErrorAction SilentlyContinue
    Check 'the extension points at the app' ($ext.'(default)' -eq 'com.example.smoke.smoke') ($ext | Out-String)
    Check 'the extension carries the content type' ($ext.'Content Type' -eq 'application/x-smoke') ($ext | Out-String)
    $openWith = Get-ItemProperty 'HKCU:\Software\Classes\.smoke\OpenWithProgids' -ErrorAction SilentlyContinue
    Check 'the app is offered under Open with' ($null -ne $openWith.PSObject.Properties['com.example.smoke.smoke']) ($openWith | Out-String)
    $class = Get-ItemProperty 'HKCU:\Software\Classes\com.example.smoke.smoke' -ErrorAction SilentlyContinue
    Check 'the file type has its name' ($class.'(default)' -eq 'Smoke file') ($class | Out-String)
    $open = Get-ItemProperty 'HKCU:\Software\Classes\com.example.smoke.smoke\shell\open\command' -ErrorAction SilentlyContinue
    Check 'the file type opens with the installed app' ($open.'(default)' -eq ('"' + (Join-Path $sbase 'smoke.exe') + '" "%1"')) ($open | Out-String)
    $out = Run $sexe.FullName @('--uninstall')
    Check '--uninstall removes the window app' (($code -eq 0) -and -not (Test-Path (Join-Path $sbase 'installed.json'))) $out
    Check '--uninstall takes the extension back' (-not (Test-Path 'HKCU:\Software\Classes\.smoke')) ((Get-ItemProperty 'HKCU:\Software\Classes\.smoke' -ErrorAction SilentlyContinue) | Out-String)
    Check '--uninstall removes the file type' (-not (Test-Path 'HKCU:\Software\Classes\com.example.smoke.smoke')) ''
}
# endregion

# region Install, stop, uninstall
$out = Run $exe @('--phpxe-install')
$base = Join-Path $env:LOCALAPPDATA 'phpxe-desktop\apps\com.example.notes'
$cmd = Join-Path $env:LOCALAPPDATA 'phpxe-desktop\bin\notes.cmd'
Check '--phpxe-install writes installed.json' (($code -eq 0) -and (Test-Path (Join-Path $base 'installed.json'))) $out
Check '--phpxe-install copies the file' (Test-Path (Join-Path $base 'notes.exe')) $out
Check '--phpxe-install writes the command' (Test-Path $cmd) $out
$out = Run $cmd @('list')
Check 'the installed command runs' (($code -eq 0) -and ($out -match 'buy milk')) $out

$out = Run $Launcher @('info', '--json')
$info = $out | ConvertFrom-Json
Check 'info lists the installed app' (@($info.apps | Where-Object { $_.id -eq 'com.example.notes' }).Count -eq 1) $out

$out = Run $Launcher @('stop', 'com.example.notes')
Check 'stop says it is not running' ($out -match "isn't running") $out

$out = Run $exe @('--phpxe-uninstall')
Check '--phpxe-uninstall removes it' (($code -eq 0) -and -not (Test-Path $cmd) -and -not (Test-Path (Join-Path $base 'installed.json'))) $out
# endregion

# region The tool's own setup
$binDir = Join-Path $env:LOCALAPPDATA 'phpxe-desktop\bin'
$installed = Join-Path $binDir 'phpxe-desktop.exe'
$out = Run $Launcher @('setup')
Check 'setup installs the command' (($code -eq 0) -and (Test-Path $installed)) $out
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
Check 'setup puts the folder on the user PATH' ((($userPath -split ';') | ForEach-Object { $_.TrimEnd('\\') }) -contains $binDir.TrimEnd('\\')) $userPath
$out = Run $installed @('version')
Check 'the installed command runs' ($out -match 'phpxe-desktop') $out
$out = Run $Launcher @('setup', '--uninstall')
Check 'setup --uninstall removes it' (($code -eq 0) -and -not (Test-Path $installed)) $out
# endregion

$out = Run $Launcher @('runtime', 'remove', 'e2e-win')
Check 'runtime remove' ($code -eq 0) $out
Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
Write-Host "All passed ($script:passed checks)."
