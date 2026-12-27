$ErrorActionPreference = 'Stop'
if (Get-ScheduledTask -TaskName 'ClaudeSync' -ErrorAction SilentlyContinue) {
  Unregister-ScheduledTask -TaskName 'ClaudeSync' -Confirm:$false
}
exit 0