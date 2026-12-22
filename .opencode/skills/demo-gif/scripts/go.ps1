schtasks /Delete /TN RipCutDemo /F 2>$null | Out-Null
schtasks /Create /TN RipCutDemo /TR 'C:\Users\mokey\ripcut-demo\run.cmd' /SC ONCE /ST 00:00 /F | Out-Null
schtasks /Run /TN RipCutDemo | Out-Null
Start-Sleep -Seconds 3
schtasks /Delete /TN RipCutDemo /F | Out-Null
Get-Content C:\Users\mokey\ripcut-demo\run.log -ErrorAction SilentlyContinue | Select-Object -First 25
Get-ChildItem C:\Users\mokey\ripcut-demo | Select Name,Length
