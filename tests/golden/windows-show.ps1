
$t = Get-ScheduledTask -TaskName 'ClaudeSync' -ErrorAction SilentlyContinue
if (-not $t) { 'none'; exit }
$i = $t | Get-ScheduledTaskInfo
[pscustomobject]@{ state = "$($t.State)"; last_run = "$($i.LastRunTime)"; last_result = $i.LastTaskResult;
  next_run = "$($i.NextRunTime)"; command = "$($t.Actions[0].Execute) $($t.Actions[0].Arguments)" } | ConvertTo-Json
