param(
    [string]$Profile = "debug",
    [Parameter(Mandatory = $true)]
    [string]$Kernel
)

$efi = Join-Path $PSScriptRoot "target\x86_64-unknown-uefi\$Profile\forma-boot.efi"
if (-not (Test-Path -LiteralPath $efi)) {
    throw "EFI image not found: $efi. Run cargo build --target x86_64-unknown-uefi first."
}

$kernelPath = Resolve-Path -LiteralPath $Kernel -ErrorAction Stop

$paths = @(
    (Join-Path $PSScriptRoot "esp\EFI\BOOT\BOOTX64.EFI"),
    (Join-Path $PSScriptRoot "esp\EFI\FormaOS\BOOTX64.EFI")
)

foreach ($path in $paths) {
    $directory = Split-Path -Parent $path
    New-Item -ItemType Directory -Force -Path $directory | Out-Null
    Copy-Item -LiteralPath $efi -Destination $path -Force
}

$kernelDestination = Join-Path $PSScriptRoot "esp\EFI\FormaOS\kernel.elf"
Copy-Item -LiteralPath $kernelPath -Destination $kernelDestination -Force

Write-Output "Deployed $efi and $kernelPath to ESP."
