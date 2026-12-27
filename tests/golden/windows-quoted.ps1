$ErrorActionPreference = 'Stop'
$a = New-ScheduledTaskAction -Execute 'C:\Users\O''Brien\My Tools\pythonw.exe' -Argument '-I C:\Users\O''Brien\sync.py auto --dir "D:\One Drive\O''Brien''s Sync" ""'
$every = New-ScheduledTaskTrigger -Once -At (Get-Date).AddMinutes(5) -RepetitionInterval (New-TimeSpan -Hours 12)
$s = New-ScheduledTaskSettingsSet -StartWhenAvailable -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Minutes 30) -MultipleInstances IgnoreNew
$d = 'Syncs Claude Code skills, MCP servers and tools between machines (claude-sync).'
try {
  $logon = New-ScheduledTaskTrigger -AtLogOn -User "$env:USERDOMAIN\$env:USERNAME"
  Register-ScheduledTask -TaskName 'ClaudeSync' -Action $a -Trigger @($logon, $every) -Settings $s -Description $d -Force | Out-Null
  'logon+interval'
} catch {
  Register-ScheduledTask -TaskName 'ClaudeSync' -Action $a -Trigger $every -Settings $s -Description $d -Force | Out-Null
  'interval'
}