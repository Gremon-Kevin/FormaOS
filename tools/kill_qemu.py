import subprocess

r = subprocess.run(
    ['powershell', '-NoProfile', '-Command',
     'Get-Process qemu-system-x86_64 -ErrorAction SilentlyContinue | Stop-Process -Force;'
     'Start-Sleep 2;'
     '(Get-Process qemu-system-x86_64 -ErrorAction SilentlyContinue | Measure-Object).Count'],
    capture_output=True, text=True)
print('remaining:', r.stdout.strip())
