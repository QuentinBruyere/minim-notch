# CI: starts the built app and takes pictures of it.
# Usage: try-windows.ps1 <minim-notch.exe> <output folder>
param($exe, $out)
New-Item -ItemType Directory -Force $out | Out-Null
$config = "$env:APPDATA/dev.minim-notch.app"
New-Item -ItemType Directory -Force $config | Out-Null
'{ "schemaVersion": 2, "modules": { "volume": { "enabled": true } } }' | Set-Content "$config/config.json"
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @'
using System; using System.Runtime.InteropServices; using System.Text;
public static class Native {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, int x, int y, uint d, IntPtr e);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
}
'@
$screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
function Shot($name) {
  $image = New-Object System.Drawing.Bitmap $screen.Width, $screen.Height
  $graphics = [System.Drawing.Graphics]::FromImage($image)
  $graphics.CopyFromScreen(0, 0, 0, 0, $image.Size)
  $image.Save("$out/$name.png")
}
function Front($when) {
  $text = New-Object System.Text.StringBuilder 200
  [void][Native]::GetWindowText([Native]::GetForegroundWindow(), $text, 200)
  "${when}: $text" | Tee-Object -Append "$out/checks.txt"
}
function Slide($y) {
  for ($i = 20; $i -ge 0; $i--) { [void][Native]::SetCursorPos($screen.Width / 2, $y + $i * 4); Start-Sleep -Milliseconds 15 }
}
Start-Process notepad
Start-Sleep 3
$app = Start-Process $exe -PassThru
Start-Sleep 12
Shot '1-closed'; Front 'before'
"running: $(-not $app.HasExited)" | Tee-Object -Append "$out/checks.txt"
Slide 14; Start-Sleep 2
Shot '2-open'
[Native]::mouse_event(2, 0, 0, 0, 0); [Native]::mouse_event(4, 0, 0, 0, 0)
Start-Sleep 1
Front 'after a click on the notch'
Slide 500; Start-Sleep 2
Shot '3-closed-again'
Get-Content "$env:LOCALAPPDATA/dev.minim-notch.app/logs/*.log" | Tee-Object "$out/minim-notch.log"
if ($app.HasExited) { throw 'Minim Notch has quit' }
