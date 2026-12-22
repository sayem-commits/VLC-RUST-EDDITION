# Temporary: what Windows knows of the player, and whether it obeys. For Windows PowerShell 5.1.
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$as = ([System.WindowsRuntimeSystemExtensions].GetMethods() | ? { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]
function Await($t, $r) { $n = $as.MakeGenericMethod($r).Invoke($null, @($t)); [void]$n.Wait(5000); $n.Result }
[void][Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager, Windows.Media.Control, ContentType = WindowsRuntime]
$m = Await ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager]::RequestAsync()) ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionManager])
$all = @($m.GetSessions()); "sessions: $($all.Count)"
foreach ($s in $all) {
  $p = Await ($s.TryGetMediaPropertiesAsync()) ([Windows.Media.Control.GlobalSystemMediaTransportControlsSessionMediaProperties])
  $i = $s.GetPlaybackInfo(); $t = $s.GetTimelineProperties()
  "$($s.SourceAppUserModelId): '$($p.Title)' by '$($p.Artist)', $($i.PlaybackStatus) at $($i.PlaybackRate), $($i.PlaybackType), $($t.Position) of $($t.EndTime), next $($i.Controls.IsNextEnabled), seek $($i.Controls.IsPlaybackPositionEnabled), cover $($null -ne $p.Thumbnail)"
}
$s = $all | Select-Object -First 1
if ($s) {
  "pause: $(Await ($s.TryPauseAsync()) ([bool]))"; Start-Sleep 1; "  now $($s.GetPlaybackInfo().PlaybackStatus)"
  "play: $(Await ($s.TryPlayAsync()) ([bool]))"; Start-Sleep 1; "  now $($s.GetPlaybackInfo().PlaybackStatus)"
  "to 40 s: $(Await ($s.TryChangePlaybackPositionAsync([long]400000000)) ([bool]))"; Start-Sleep 1; "  now $($s.GetTimelineProperties().Position)"
}
