# Uploads a file to "Claude/Archivos compartidos" in Google Drive and prints a shareable link.
# Usage: .\subir-drive.ps1 <file>
# Note: the link is readable by anyone who has it.
param([Parameter(Mandatory)][string]$Archivo)
$rc = "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\Rclone.Rclone_Microsoft.Winget.Source_8wekyb3d8bbwe\rclone-v1.75.2-windows-amd64\rclone.exe"
$nombre = Split-Path $Archivo -Leaf
$destino = "gdrive:Claude/Archivos compartidos"
& $rc copy $Archivo $destino -q
if (-not $?) { exit 1 }
& $rc link "$destino/$nombre" -q
