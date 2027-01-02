# phpxe-desktop on Windows

What's different on Windows, where everything lives, and what to do when Windows' security software gets in the way.
The README has the full map of the tool; this page is the Windows side of it, written from setting up a real Windows 11
laptop with Bitdefender from nothing.

- [Install, update, remove](#install-update-remove)
- [Where things are](#where-things-are)
- [What's different from Linux](#whats-different-from-linux)
- [Making apps on Windows](#making-apps-on-windows)
- [Security software](#security-software): Smart App Control, SmartScreen, antivirus, ransomware guards, firewalls
- [Checks to run when something fails](#checks-to-run-when-something-fails)

## Install, update, remove

In PowerShell (Windows PowerShell 5.1 is enough, no administrator needed):

```powershell
irm https://raw.githubusercontent.com/acidtumbleweed/phpxe-desktop/main/install.ps1 | iex
```

With options (`-Dev` adds Git, Rust, the Visual Studio Build Tools, a PHP for `phpxe-desktop run` and Composer; `-Yes`
asks nothing):

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/acidtumbleweed/phpxe-desktop/main/install.ps1))) -Dev
```

It installs the WebView2 runtime when it's missing, the `phpxe-desktop` command, and xe-market, xe-control and
xe-widget, each checked before it's run (the command against its `.sha256`, the apps against their publisher's signing
keys). New terminals find `phpxe-desktop` on the PATH.

**Updating = the same command again.** It replaces the `phpxe-desktop` command with the latest release and updates the
three apps; settings and data stay. Close xe-market (it sits in the notification area: right-click, Quit) and the other
apps first: a running program can be replaced, but the running copy stays the old one until it's started again. Then
open a new terminal and check with `phpxe-desktop --version`. Every other app updates through xe-market (Installed →
Update all), or by running its new `<name>-windows-x86_64.exe` with `--install` over the old one.

**Apps pick up a newer launcher by themselves**: an installed app hands over to the installed `phpxe-desktop` command
when that is newer (README "Launcher fixes reach built apps"), so a launcher fix needs a new phpxe-desktop release and
the installer again, not a rebuild of every app.

**Removing**: apps from xe-market or xe-control (or `<command> --uninstall --purge`), then `phpxe-desktop setup
--uninstall`.

## Where things are

| What | Where |
|---|---|
| The command, app commands (`<command>.cmd`), Composer (`composer.cmd`) | `%LOCALAPPDATA%\phpxe-desktop\bin` (on your PATH) |
| Installed apps (`<command>.exe`, `<id>.ico`, `installed.json`) | `%LOCALAPPDATA%\phpxe-desktop\apps\<id>` |
| PHP that apps carry inside them, unpacked once and shared | `%LOCALAPPDATA%\phpxe-desktop\runtimes\<id>\bin\php.exe` |
| PHP for `run`, for builds and for "fetched" apps (`runtime fetch`) | `%APPDATA%\phpxe-desktop\runtimes\<name>\bin\php.exe` |
| Settings, the list of PHPs (`runtimes.json`), your signing key | `%APPDATA%\phpxe-desktop` |
| A running app's control file and local API adverts | `%LOCALAPPDATA%\phpxe-desktop\run` |
| One app's unpacked copy, web view data and logs (`logs\php.log`, `logs\launcher.log`) | `%LOCALAPPDATA%\<app id>` |
| One app's own data | `%APPDATA%\<app id>` |
| Start Menu entries | Start Menu → Programs (one `.lnk` per app) |
| Start at sign-in | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` |
| File types an app registered | `HKCU\Software\Classes` |
| `-System` installs (an administrator's PowerShell) | `Program Files\phpxe-desktop` |

Two PHP folders matter below: apps run on the PHP under **`%LOCALAPPDATA%`**, your own projects (Composer, `run`,
builds) on the one under **`%APPDATA%`**. Security software treats each `php.exe` as a separate program.

## What's different from Linux

- **Windows are WebView2** (Microsoft Edge's engine) instead of WebKitGTK. The settings for app windows in xe-control
  (DMA-BUF, compositing, video decoding, backend) are for WebKitGTK and do nothing here.
- **A new window is cut to the screen.** Windows gives a window exactly the size its manifest asks for; on a laptop
  scaled to 150% that can be taller than the room above the taskbar. The launcher cuts a new window to its screen's
  work area and moves it inside before showing it (releases after 0.5.36).
- **Several PHPs instead of one.** PHP's built-in server can only share its work between workers where it can fork,
  which Windows can't: there it answered one request at a time, so a page's requests queued behind each other and
  one slow request held up the whole app. The launcher starts one PHP server per worker (`php.workers`, 4 unless the
  manifest says otherwise) and a front door on the window's port that hands each connection to the least busy one
  (releases after 0.5.36). Task Manager shows that many `php.exe` per app; `PHPXE_SERVER_POOL=0` goes back to one.
- **A terminal inside an app.** `phpxe-desktop pty [--cols N] [--rows N] [--size FILE] [--out FILE] -- program` runs a program in a
  pseudo-console (ConPTY, Windows 10 1809 or newer): its output is terminal text on the command's output (or appended to `--out`'s file), the
  command's input is what's typed, and writing "cols rows" to FILE resizes it. xe-developer's terminal uses it.
- **No php on the PATH.** The installer registers a PHP with phpxe-desktop instead of putting one on the PATH (see
  "Making apps").
- **A program PHP starts ends with the app** (the PHP server lives in a job object that is closed with it). Apps that
  start something that must go on (xe-market starting an app, xe-developer's jobs) use `Desktop::Start`.
- **Apps and PHP talk over a loopback TCP port** with a key file in `%LOCALAPPDATA%\phpxe-desktop\run`, not a Unix
  socket. Nothing listens on the network: every port is on 127.0.0.1.
- **File modes mean nothing.** A key file asked for as 0600 is private because your profile folder is.
- **Paths**: the launcher hands PHP and pages plain paths (`C:\dev\my-app`), never Windows' long form (`\\?\C:\…`),
  which PHP can't open (fixed in 0.5.36: before it, `phpxe-desktop run` failed with `require(\\?\C:\…)`).
- Not there yet: static-php.dev downloads and the built-in terminal in xe-developer, `pcntl`/`posix` in the Windows
  PHPs, notifications under the app's own name (they show under Windows PowerShell's), an ARM build.

The README's "Building phpxe-desktop → Windows" lists the window-side differences (pop-ups, the tray icon, file
types).

## Making apps on Windows

- **Tools**: the installer's `-Dev` gets Git, Rust and the Visual Studio Build Tools through winget, fetches a static
  PHP (`phpxe-desktop runtime fetch`, then `runtime add`) and installs Composer as
  `%LOCALAPPDATA%\phpxe-desktop\bin\composer.cmd`, which runs Composer with that PHP.
- **`php` isn't a command.** In composer.json scripts write `@php tests/run.php`, not `php tests/run.php`: `@php` is
  the PHP Composer itself runs on. A manifest's `build.before` and `dev.run` commands may say `php` or
  `vendor/bin/phpxe`: the launcher runs them with the app's PHP first on the PATH and writes a leading `vendor/bin/x`
  with backslashes for cmd. To call PHP yourself:

  ```powershell
  $r = Get-Content "$env:APPDATA\phpxe-desktop\runtimes.json" -Raw | ConvertFrom-Json
  & $r.runtimes.($r.default).php --version
  ```

- **Tests run on Windows too.** xe-deploy's release check runs `composer test` on the computer you release from, so a
  test suite may not need a shell (`rm -rf`, shell-script stand-ins for programs), `/proc`, POSIX file modes, or the
  real profile folders: point `USERPROFILE`, `APPDATA`, `LOCALAPPDATA`, `ProgramData` and `ProgramFiles` at a temp
  folder the way `HOME` and `XDG_*` are on Linux.
- **Windows files come from the Linux runner.** The release workflow (xe-deploy's template) builds
  `<command>-windows-x86_64.exe` with `build --target x86_64-windows`; nothing needs to be built on Windows to release
  for it. A market listing names them under `x86_64-windows`.
- **Places, not paths.** Code that looks after other apps takes every folder from `Phpxe\Desktop\Places` and never
  assumes `/`, `~/.config` or that a full path starts with a slash (`C:\…`, `\\server\…`).

## Security software

Nothing phpxe-desktop ships for Windows is Authenticode-signed yet. To Windows and to antivirus products the installer,
the apps and the PHP they carry are unknown programs from the internet, and what they legitimately do (copy themselves
into your profile, add a PATH entry and Start Menu shortcuts, unpack a `php.exe` that opens a local port and downloads
files) is also what malware does. Expect some of the following on a machine with more than Windows' own defaults.
Signing the Windows files is planned; until then this is what each guard looks like and what gets you past it.

Everything below is about telling your own security software that programs you chose to install are yours. What
phpxe-desktop checks itself stays on regardless: the command against its published sha256, every app against its
publisher's Ed25519 keys (pinned in xe-market), every downloaded PHP against the runtimes index's sha256.

### Smart App Control (Windows 11)

**Looks like**: "An Application Control policy has blocked this file" when running a downloaded `.exe`.

**Why**: a file downloaded by a browser carries the "mark of the web", and Smart App Control refuses unsigned programs
that have it. There is no "run anyway".

**Do**: remove the mark from a file you downloaded yourself, then run it:

```powershell
Unblock-File .\xe-market-windows-x86_64.exe
```

The installer does that for everything it downloads, and xe-market writes its downloads without the mark, so this
only comes up for files you fetch by hand. Smart App Control can also be switched off (Windows Security → App &
browser control → Smart App Control); Windows doesn't let you switch it back on without resetting the PC, so prefer
`Unblock-File`.

### SmartScreen

**Looks like**: a blue "Windows protected your PC" box when starting a downloaded program.

**Do**: More info → Run anyway. It asks once per file.

### Antivirus takes the PHP

**Looks like**: apps that worked stop starting; the installer says `The PHP in …\runtimes\php-… is gone (an antivirus
took it?)`; `composer` answers that its `php.exe` doesn't exist. The product's notifications name `php.exe`.

**Why**: static PHP builds are a common false positive, and a `php.exe` unpacked by another unsigned program more so.

**Do**: add the folders under [Exceptions](#exceptions-to-add) to the antivirus, then run the installer again: it
notices a PHP whose `php.exe` is gone and fetches it again, and an app unpacks its own PHP again at its next start.

### A ransomware or behaviour guard puts files back and locks them

**Looks like**: `Access is denied. (os error 5)` from the installer or an app's install, on files you own; even an
administrator's `takeown` and `icacls` are refused on exactly those files; pausing the antivirus changes nothing.

**Why**: an unsigned program writing a batch of `.exe` and `.cmd` files into AppData looks like ransomware. Products
with a remediation module (Bitdefender's Ransomware Remediation and Advanced Threat Defense) stop the program, restore
the files from their own backup and then guard the restored files from a driver. Pausing the product stops its scanner,
not that driver; the guard stays until Windows restarts.

**Do**, in this order:

1. Add the [exceptions](#exceptions-to-add), for the antivirus and for the behaviour module separately (they keep
   separate lists).
2. Restart Windows. This is what releases the guarded files.
3. Clear what was guarded, so the installer starts clean (settings in `%APPDATA%\phpxe-desktop` stay; its PHPs are
   fetched again):

   ```powershell
   Get-Process xe-market, xe-control, phpxe-desktop -ErrorAction SilentlyContinue | Stop-Process -Force
   Remove-Item -Recurse -Force "$env:LOCALAPPDATA\phpxe-desktop"
   Remove-Item -Recurse -Force "$env:APPDATA\phpxe-desktop\runtimes"
   ```

4. Run the installer again.

### A firewall blocks PHP

**Looks like**, all at once: xe-market shows no updates and says "Showing the copy that came with xe-market: the list
couldn't be read online"; downloads in xe-market fail; the reason given is `An attempt was made to access a socket in
a way forbidden by its access permissions` (Windows socket error 10013). For projects: `composer install` prints
`curl error 7 … Failed to connect to repo.packagist.org:443 after 0 ms`, then `Failed to download … from dist: … could
not be written to …\vendor\composer\tmp-….zip: Failed to open stream: Permission denied` (misleading: the download
never arrived). The apps themselves open fine, because their servers only use 127.0.0.1.

**Why**: a firewall that asks per program (Bitdefender's, not Windows' own, which allows outgoing connections by
default) refuses an unknown `php.exe` any connection, silently. "After 0 ms" means the connection was refused on this
computer before it left.

**Do**: allow each `php.exe` in the firewall's rules: any network, any protocol, both directions. There are two kinds
([Where things are](#where-things-are)), and they're separate programs to a firewall:

```powershell
Get-ChildItem "$env:LOCALAPPDATA\phpxe-desktop\runtimes", "$env:APPDATA\phpxe-desktop\runtimes" -Recurse -Filter php.exe | Select-Object FullName
```

The first kind is what xe-market and the other apps fetch with; the second is what Composer and `phpxe-desktop run`
use (`Get-Content "$env:LOCALAPPDATA\phpxe-desktop\bin\composer.cmd"` names it). A PHP fetched later, or a new PHP
inside an app's update, is a new file in a new folder and needs its own rule. Until the rule is there, Composer can
get packages through Git instead, since `git.exe` is a program the firewall already knows:

```powershell
composer install --prefer-source
```

### Exceptions to add

For a machine you use phpxe-desktop apps on:

```
%LOCALAPPDATA%\phpxe-desktop
%APPDATA%\phpxe-desktop
```

For a machine you make apps on, also the folder your projects are in (for example `C:\dev`) and each app's own folder
under `%LOCALAPPDATA%` (`com.acidtumbleweed.xemarket`, `…xecontrol`, `…xedeveloper`, `…xedeploy`): builds write
executables there all day.

Products keep one list per protection module. Add the folders to each that offers it: the file scanner (on-access),
the behaviour monitor, and ransomware protection; the firewall takes programs, not folders.

**Bitdefender**, as used on the laptop this page comes from (labels move a little between versions):

- *Files*: Protection → Antivirus → Open → Settings → Manage exceptions → Add an exception → paste a folder → switch
  on **Antivirus** and **Advanced Threat Defense** → Save.
- *Behaviour*: Protection → Advanced Threat Defense → Open → Settings → Manage exceptions: the same folders, and the
  programs `phpxe-desktop.exe` and each app's `.exe` under `apps` if it still complains.
- *Ransomware Remediation*: its own panel under Protection in some versions, inside Advanced Threat Defense's settings
  in others; switch it off while installing if exceptions alone don't stop it, then on again.
- *Firewall*: Protection → Firewall → Settings → Rules → Add rule → Program path = the `php.exe` → Permission Allow,
  Network type Any, Protocol Any, Direction Both.
- *What it did*: Notifications in the left bar names the file and the module for every block. Read it first: it turns
  guessing into a two-minute fix.

Other products have the same four places under other names (exclusions, behaviour shield, protected folders or
ransomware shield, application rules in the firewall). Windows' own: Windows Security → Virus & threat protection →
Manage settings → Exclusions, and Ransomware protection → Controlled folder access → Allow an app.

## Checks to run when something fails

**Can PHP reach the internet?** (the firewall question). It should print a signature's text, not a warning and
`bool(false)`:

```powershell
$r = Get-Content "$env:APPDATA\phpxe-desktop\runtimes.json" -Raw | ConvertFrom-Json
& $r.runtimes.($r.default).php -r "var_dump(file_get_contents('https://github.com/acidtumbleweed/xe-market/releases/latest/download/xe-market-windows-x86_64.exe.sig'));"
```

**Is it Windows' own firewall?** Outbound should be Allow on every profile, with no block rule naming php:

```powershell
Get-NetFirewallProfile | Select-Object Name, Enabled, DefaultOutboundAction
Get-NetFirewallRule -Direction Outbound -Enabled True -Action Block | Where-Object { ($_ | Get-NetFirewallApplicationFilter).Program -like '*php*' } | Select-Object DisplayName
```

**Can you write where the tool installs?** A refusal here on your own folder is a guard, not a permission:

```powershell
$bin = "$env:LOCALAPPDATA\phpxe-desktop\bin"
Set-Content "$bin\write-test.txt" 'hi'; Get-Item "$bin\write-test.txt" | Select-Object Name; Remove-Item "$bin\write-test.txt"
(Get-Acl $bin).Owner
```

**Are the PHPs still there?**

```powershell
Get-ChildItem "$env:LOCALAPPDATA\phpxe-desktop\runtimes", "$env:APPDATA\phpxe-desktop\runtimes" -Recurse -Filter php.exe | Select-Object FullName
phpxe-desktop doctor
```

**What did an app say?** Its PHP's errors are in `%LOCALAPPDATA%\<app id>\logs\php.log`, the launcher's own last words
in `logs\launcher.log` beside it. An app that can't read something online says why in its window (xe-market: the
Sources panel and the "Last looked" line carry the system's own reason).

| Message | Most likely | Section |
|---|---|---|
| An Application Control policy has blocked this file | Smart App Control, a hand-downloaded file | [Smart App Control](#smart-app-control-windows-11) |
| Windows protected your PC | SmartScreen | [SmartScreen](#smartscreen) |
| The PHP in … is gone | antivirus quarantine | [Antivirus takes the PHP](#antivirus-takes-the-php) |
| Access is denied. (os error 5) on your own files | a ransomware/behaviour guard | [A guard puts files back](#a-ransomware-or-behaviour-guard-puts-files-back-and-locks-them) |
| …socket in a way forbidden by its access permissions | a firewall blocking `php.exe` | [A firewall blocks PHP](#a-firewall-blocks-php) |
| curl error 7 … after 0 ms, then a zip that "could not be written" | the same, for Composer's PHP | [A firewall blocks PHP](#a-firewall-blocks-php) |
| `require(\\?\C:\…)`: Failed to open stream | a launcher older than 0.5.36 | update: the installer again |
| 'php' is not recognized | a script says `php` | [Making apps](#making-apps-on-windows) |
| A window reaches under the taskbar | launcher 0.5.36 or older | update: the installer again |
| Everything in an app is slow, clicks wait for each other | launcher 0.5.36 or older: one PHP answering one request at a time | update: the installer again |
