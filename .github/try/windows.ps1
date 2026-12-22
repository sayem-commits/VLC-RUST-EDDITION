# Temporary: uses the installed program in a real window and collects pictures and measurements.
param([string]$Out)
$ErrorActionPreference = 'Continue'
New-Item -ItemType Directory -Force $Out | Out-Null
Start-Transcript "$Out\log.txt" | Out-Null
$env:VLC_RUST_HOME = "$env:RUNNER_TEMP\vrh"; New-Item -ItemType Directory -Force $env:VLC_RUST_HOME | Out-Null
'{"remote_enabled":true,"remote_port":8099,"remote_password":"x","autoplay_folder":false}' | Set-Content -Encoding ascii "$env:VLC_RUST_HOME\settings.json"
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class W {
  public struct R { public int L, T, Rt, B; }
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, IntPtr e);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out R r);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr h);
  [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h);
  [DllImport("user32.dll")] public static extern int GetWindowLong(IntPtr h, int i);
  [DllImport("user32.dll")] public static extern void keybd_event(byte k, byte s, uint f, IntPtr e);
  public static void Tap(byte k) { keybd_event(k, 0, 1, IntPtr.Zero); System.Threading.Thread.Sleep(40); keybd_event(k, 0, 3, IntPtr.Zero); }
  delegate bool E(IntPtr h, IntPtr p);
  [DllImport("user32.dll")] static extern bool EnumWindows(E e, IntPtr p);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint p);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  // The largest visible window of a process.
  public static IntPtr Main(int id) { IntPtr best = IntPtr.Zero; long size = 10000;
    EnumWindows((h, p) => { uint q; GetWindowThreadProcessId(h, out q); R r; if (q == id && IsWindowVisible(h) && GetWindowRect(h, out r)) { long a = (long)(r.Rt - r.L) * (r.B - r.T); if (a > size) { size = a; best = h; } } return true; }, IntPtr.Zero); return best; }
}
'@
function Shot($n) {
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $m = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  [System.Drawing.Graphics]::FromImage($m).CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
  $m.Save("$Out\$n.png"); Write-Host "[shot] $n"
}
function Get-State { $a = [Convert]::ToBase64String([Text.Encoding]::ASCII.GetBytes(':x')); try { $s = Invoke-RestMethod -TimeoutSec 4 -Headers @{Authorization = "Basic $a"} 'http://127.0.0.1:8099/requests/status.json'; "$($s.state) $($s.time)/$($s.length) pos $([math]::Round($s.position, 3)) full $($s.fullscreen), shown $($s.stats.displayedpictures) lost $($s.stats.lostpictures), sound lost $($s.stats.lostabuffers)" } catch { "no answer: $_" } }
function Rect { $r = New-Object W+R; [void][W]::GetWindowRect($h, [ref]$r); $script:r = $r; "window $($r.L),$($r.T) $($r.Rt - $r.L)x$($r.B - $r.T) max $([W]::IsZoomed($h)) min $([W]::IsIconic($h)) style $('{0:x}' -f [W]::GetWindowLong($h, -16))" }
function Key($k) { [void][W]::SetForegroundWindow($h); Start-Sleep -Milliseconds 150; [System.Windows.Forms.SendKeys]::SendWait($k); Start-Sleep -Milliseconds 900 }
function Click($x, $y) { [void][W]::SetCursorPos($x, $y); Start-Sleep -Milliseconds 250; [W]::mouse_event(2, 0, 0, 0, 0); Start-Sleep -Milliseconds 60; [W]::mouse_event(4, 0, 0, 0, 0); Start-Sleep -Milliseconds 900 }
function Drag($x, $y, $dx, $dy) { [void][W]::SetCursorPos($x, $y); Start-Sleep -Milliseconds 300; [W]::mouse_event(2, 0, 0, 0, 0); Start-Sleep -Milliseconds 200; 1..8 | % { [void][W]::SetCursorPos([int]($x + $dx * $_ / 8), [int]($y + $dy * $_ / 8)); Start-Sleep -Milliseconds 40 }; Start-Sleep -Milliseconds 200; [W]::mouse_event(4, 0, 0, 0, 0); Start-Sleep -Milliseconds 900 }
function Start-It([string[]]$a, $log) { $o = @{ FilePath = $exe; PassThru = $true; RedirectStandardError = "$Out\$log"; RedirectStandardOutput = "$Out\$log.out" }; if ($a) { $o.ArgumentList = $a }; Start-Process @o }

try { Set-DisplayResolution -Width 1600 -Height 900 -Force } catch { "resolution: $_" }
"screen: $([System.Windows.Forms.Screen]::PrimaryScreen.Bounds)"
$dir = "$env:LOCALAPPDATA\Programs\VLC Rust Edition"; $exe = "$dir\vlc-rust.exe"
$ff = "$env:FFMPEG_DIR\bin\ffmpeg.exe"
$clip = "$env:RUNNER_TEMP\ক্লিপ clip.mp4"
& $ff -v error -y -f lavfi -i testsrc2=size=1280x720:rate=30:duration=60 -f lavfi -i "sine=frequency=440:duration=60" -c:v mpeg4 -q:v 4 -c:a aac "$env:RUNNER_TEMP\c.mp4"; Move-Item -Force "$env:RUNNER_TEMP\c.mp4" $clip

"=== what FFmpeg was built with"; (& $ff -hide_banner -buildconf 2>&1 | Select-String -NotMatch 'extra-|prefix|cross|arch|target') -replace '^\s+', '' -join ' '
"=== Direct3D"
Get-ChildItem $dir -Filter *.dll | % { "$($_.Name) $($_.Length)" }; Test-Path "$env:WINDIR\System32\d3dcompiler_47.dll"
$t = Get-Date; $p = Start-It @('-vv') 'app.txt'
for ($i = 0; $i -lt 500; $i++) { $h = [W]::Main($p.Id); if ($h -ne 0) { break }; Start-Sleep -Milliseconds 10 }
$p.Refresh(); "window after $(((Get-Date) - $t).TotalSeconds) s, title $($p.MainWindowTitle)"
Start-Sleep 3; Rect; Shot '01-home'
"=== second start"
$t = Get-Date; $q = Start-It @("`"$clip`"") 'app1.txt'; $q.WaitForExit(8000); "exit $($q.ExitCode) after $(((Get-Date) - $t).TotalSeconds) s"
Start-Sleep 2; Get-State; Shot '02-playing'; Start-Sleep 5; Get-State
"=== keys"
Key ' '; Get-State; Key ' '; Get-State; Key 'f'; Start-Sleep 1; Rect; Shot '03-full'; Key '{ESC}'; Start-Sleep 1; Rect; Get-State
"=== move, resize, maximise, minimise"
Rect; Drag ($r.L + 500) ($r.T + 20) (-60) 40; Rect
Drag ($r.Rt - 3) ($r.B - 3) (-100) (-50); Rect; Shot '04-resized'
[void][W]::SetCursorPos($r.L + 400, $r.T + 300); Start-Sleep -Milliseconds 300
Click ($r.Rt - 63) ($r.T + 20); Rect; Shot '05-max'; Click ($r.Rt - 63) ($r.T + 20); Rect
Click ($r.Rt - 105) ($r.T + 20); Rect; Get-State; $q = Start-It @() 'app2.txt'; Start-Sleep 2; Rect; Get-State
"=== media keys: play/pause twice, stop at the end of all this; first with the window in front, then without"
Get-State; [W]::Tap(0xB3); Start-Sleep 1; Get-State; Shot '11-media'; [W]::Tap(0xB3); Start-Sleep 1; Get-State
$n = Start-Process notepad -PassThru; Start-Sleep 3; [void][W]::SetForegroundWindow([W]::Main($n.Id)); Start-Sleep 1
[W]::Tap(0xB3); Start-Sleep 1; Get-State; [W]::Tap(0xB3); Start-Sleep 1; Get-State
Get-Process notepad -ErrorAction SilentlyContinue | Stop-Process -Force
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$PSScriptRoot\media.ps1" 2>&1 | Out-Host; Get-State
"=== taskbar"
[void][W]::SetCursorPos(1010, 860); 1..12 | % { [W]::mouse_event(1, 1, 1, 0, 0); Start-Sleep -Milliseconds 60 }; Start-Sleep 2; Shot '12-taskbar'
$b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds; [void][W]::SetCursorPos(800, 300); Start-Sleep 1
"=== mini player, dialog"
Key '^+m'; Start-Sleep 1; Rect; Shot '06-mini'; Key '^+m'; Start-Sleep 1; Rect
Key '^o'; Start-Sleep 3; Shot '07-dialog'; [System.Windows.Forms.SendKeys]::SendWait('{ESC}'); Start-Sleep 1
Key '^p'; Start-Sleep 1; Shot '08-settings'; Key '{ESC}'
$c1 = $p.TotalProcessorTime; Start-Sleep 6; $p.Refresh(); "cpu $((($p.TotalProcessorTime - $c1).TotalSeconds / 6 * 100).ToString('0')) %, memory $([int]($p.WorkingSet64 / 1MB)) MB"
"=== close"
Rect; Click ($r.Rt - 21) ($r.T + 20); [void]$p.WaitForExit(6000); "closed $($p.HasExited), exit $($p.ExitCode)"
Get-ChildItem $env:VLC_RUST_HOME | % { $_.Name }; Get-Content -Raw "$env:VLC_RUST_HOME\history.json"
"=== log"; Get-Content "$Out\app.txt" | Select-String -NotMatch 'DEBUG ffmpeg' | Select-Object -Last 80
"=== sound: starts without a device, then one appears"
$p = Start-It @('-vv', "`"$clip`"") 'app5.txt'; Start-Sleep 4; Get-State; Shot '13-no-sound'
# "Scream" is a sound card made of software. Its driver is signed here, with a certificate of our own.
$sc = "$env:RUNNER_TEMP\scream"; curl.exe -fsSL --retry 5 -o "$sc.zip" https://github.com/duncanthrax/scream/releases/download/4.0/Scream4.0.zip; Expand-Archive -Force "$sc.zip" $sc
$cat = Get-ChildItem $sc -Recurse -Filter Scream.cat | ? FullName -match 'x64' | Select-Object -First 1; $inf = $cat.FullName -replace 'cat$', 'inf'
$c = New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=Trial of a sound card' -CertStoreLocation Cert:\LocalMachine\My
Export-Certificate -Cert $c -FilePath "$sc.cer" | Out-Null; foreach ($w in 'Root', 'TrustedPublisher') { Import-Certificate -FilePath "$sc.cer" -CertStoreLocation "Cert:\LocalMachine\$w" | Out-Null }
$sign = Get-ChildItem 'C:\Program Files (x86)\Windows Kits\10\bin\*\x64\signtool.exe' | Select-Object -Last 1; "signing with $sign"
& $sign.FullName sign /fd SHA256 /sm /s My /sha1 $c.Thumbprint $cat.FullName 2>&1 | Out-Host
$o = 'HKLM:\SYSTEM\CurrentControlSet\Services\Scream\Options'; New-Item -Force $o | Out-Null; Set-ItemProperty $o UnicastIPv4 '127.0.0.1'; Set-ItemProperty $o UnicastPort 4010 -Type DWord
New-NetFirewallRule -DisplayName scream -Direction Inbound -Protocol UDP -LocalPort 4010 -Action Allow | Out-Null
& (Get-ChildItem $sc -Recurse -Filter devcon-x64.exe | Select-Object -First 1).FullName install $inf '*Scream' 2>&1 | Out-Host
Start-Sleep 6; Get-State; Shot '14-sound'; $p.Kill(); Start-Sleep 1
Get-Content "$Out\app5.txt" | Select-String 'audio|sound'
Get-CimInstance Win32_SoundDevice | Format-Table Name, Status | Out-String
python -m pip install -q numpy scipy 2>&1 | Out-Host
$env:PYTHONIOENCODING = 'utf-8'; python "$PSScriptRoot\sound.py" $Out $exe 2>&1 | Out-Host
"=== OpenGL of the driver"
curl.exe -fsSL --retry 5 -o mesa.7z https://github.com/pal1000/mesa-dist-win/releases/download/26.3.2/mesa3d-26.3.2-release-msvc.7z
7z x -y -omesa mesa.7z | Out-Null
Copy-Item mesa\x64\opengl32.dll, mesa\x64\libgallium_wgl.dll $dir
$env:GALLIUM_DRIVER = 'llvmpipe'; $env:VLC_RUST_GL = 'wgl'
$p = Start-It @('-vv', "`"$clip`"") 'app3.txt'; Start-Sleep 5; Get-State; Shot '09-opengl'; $p.Kill(); Start-Sleep 1
Get-Content "$Out\app3.txt" | Select-String 'drawing with'
"=== neither of them"
$env:VLC_RUST_GL = $null; Remove-Item "$dir\opengl32.dll", "$dir\libgallium_wgl.dll"; Rename-Item "$dir\libEGL.dll" 'x.dll'
$p = Start-It @('-v') 'app4.txt'; Start-Sleep 6; Shot '10-neither'; Get-Process vlc-rust -ErrorAction SilentlyContinue | % { "running $($_.Id)"; $_.Kill() }
Rename-Item "$dir\x.dll" 'libEGL.dll'; Get-Content "$Out\app4.txt"
Stop-Transcript | Out-Null
