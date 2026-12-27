$ErrorActionPreference = 'Stop'
$a = New-ScheduledTaskAction -Execute 'C:\Tools\syncskillw.exe' -Argument 'auto'
$every = New-ScheduledTaskTrigger -Once -At (Get-Date).AddMinutes(5) -RepetitionInterval (New-TimeSpan -Hours 4)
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