# Installs r7z on a Windows machine used for nothing else, and has Windows
# itself read what it makes. usage: windows.ps1 <r7z-setup-x64.exe>
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = 'Stop'
$script:bad = 0
function Check($what, $ok) { if ($ok) { Write-Host "ok    $what" } else { $script:bad++; Write-Host "::error::$what" } }
function Run($exe, $list) { $p = Start-Process $exe -ArgumentList $list -PassThru; if (!$p.WaitForExit(180000)) { $p.Kill(); throw "$exe $list does not end" }; $p.ExitCode }
function Sum($dir) { (Get-ChildItem $dir -Recurse -File | Sort-Object { $_.FullName.Substring($dir.Length) } | ForEach-Object { $_.FullName.Substring($dir.Length) + ' ' + (Get-FileHash $_.FullName).Hash }) -join "`n" }
$setup = (Resolve-Path $Setup).Path
$t = Join-Path ([IO.Path]::GetTempPath()) "r7z test $PID"; New-Item -ItemType Directory "$t\in\sub folder" | Out-Null; Set-Location $t
$home7 = "$env:LOCALAPPDATA\Programs\r7z"; $r = "$home7\r7z.exe"; $fm = "$home7\r7zfm.exe"; $classes = 'HKCU:\Software\Classes'

# ---- installing
Check 'installs' ((Run $setup '/S') -eq 0)
Check 'programs are there' ((Test-Path $r) -and (Test-Path $fm) -and (Test-Path "$home7\names\cnc.txt.zst"))
Check 'listed under installed apps' (Test-Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\r7z')

# ---- what Windows reads
Copy-Item $fm 'in\program.exe'; Copy-Item "$home7\THIRD-PARTY.txt" 'in\sub folder\text.txt'
$noise = [byte[]]::new(3000001); [Random]::new(1).NextBytes($noise); [IO.File]::WriteAllBytes("$t\in\noise.bin", $noise)
$want = Sum "$t\in"
foreach ($k in 'lzx', 'lzx:15', 'mszip', 'copy') {
    $n = $k.Replace(':', ''); & $r a "$n.cab" .\in\* "-mkind=$k" | Out-Null; New-Item -ItemType Directory "$t\cab-$n" | Out-Null
    $o = & "$env:SystemRoot\System32\expand.exe" "$n.cab" '-F:*' "$t\cab-$n" 2>&1
    $same = (Sum "$t\cab-$n") -eq $want; Check "Windows' expand reads a cabinet ($k)" $same; if (!$same) { $o | Select-Object -Last 5; Get-ChildItem "$t\cab-$n" -Recurse | Out-String | Write-Host }
}
& $r a z.zip .\in\* | Out-Null; Expand-Archive z.zip "$t\zip"; Check 'Windows reads a zip' ((Sum "$t\zip") -eq $want)
New-Item -ItemType Directory "$t\tar" | Out-Null; & $r a t.7z .\in\* | Out-Null; & "$env:SystemRoot\System32\tar.exe" -xf t.7z -C "$t\tar"; Check 'Windows reads a 7z' ((Sum "$t\tar") -eq $want)
& $r a d.iso .\in\* -mlabel=R7ZTEST | Out-Null
try {
    $v = Mount-DiskImage "$t\d.iso" -PassThru | Get-Volume; Check 'Windows mounts an iso' ($v.FileSystemLabel -eq 'R7ZTEST' -and (Sum "$($v.DriveLetter):\") -eq ($want -replace '(?m)^\\', ''))
} catch { Check "Windows mounts an iso: $_" $false } finally { Dismount-DiskImage "$t\d.iso" -ErrorAction SilentlyContinue | Out-Null }
# A disk with a FAT partition of its own, made by diskpart, packed by r7z and mounted again
$src = "$t\src.vhd"; "create vdisk file=`"$src`" maximum=64 type=fixed`nattach vdisk`ncreate partition primary`nformat fs=fat32 quick label=R7ZDISK`nassign`ndetach vdisk" | Set-Content dp.txt
diskpart /s dp.txt | Out-Null
if (Test-Path $src) {
    $raw = [IO.File]::ReadAllBytes($src); [IO.File]::WriteAllBytes("$t\disk.img", $raw[0..($raw.Length - 513)])
    foreach ($k in @('vhdx', @()), @('vhd', @()), @('vhd', @('-mkind=fixed'))) {
        $f = "$t\d$($k[1].Count).$($k[0])"; & $r a $f disk.img @($k[1]) | Out-Null
        try { $x = Mount-DiskImage $f -Access ReadOnly -PassThru | Get-Disk; $l = ($x | Get-Partition | Get-Volume).FileSystemLabel; Check "Windows mounts a $($k[0]) $($k[1]) ($l)" ($x.Size -eq 64MB -and $l -contains 'R7ZDISK') }
        catch { Check "Windows mounts a $($k[0]) $($k[1]): $_" $false } finally { Dismount-DiskImage $f -ErrorAction SilentlyContinue | Out-Null }
    }
} else { Write-Host 'skip  no disk could be made here' }

# ---- file associations
Add-Type @'
using System; using System.Text; using System.Runtime.InteropServices;
public static class Assoc {
  [DllImport("shlwapi.dll", CharSet = CharSet.Unicode)] static extern int AssocQueryStringW(uint f, int s, string a, string e, StringBuilder o, ref uint n);
  public static string Exe(string ext) { var b = new StringBuilder(1024); uint n = 1024; return AssocQueryStringW(0x400, 2, ext, null, b, ref n) == 0 ? b.ToString() : ""; }
}
'@
$given = (Get-Item 'HKCU:\Software\r7z\Capabilities\FileAssociations').Property
Check "offered for $($given.Count) types" ($given.Count -gt 300)
foreach ($e in '.uha', '.zpaq', '.rpf', '.ba2', '.rvz', '.squashfs') { Check "Windows opens $e with r7z ($([Assoc]::Exe($e)))" ([Assoc]::Exe($e) -eq $fm) }
foreach ($e in '.exe', '.dll', '.docx', '.msi', '.dat') { Check "$e is left alone" (".$($e.Trim('.'))" -notin $given -and !(Test-Path "$classes\r7z$e")) }
foreach ($e in '.zip', '.iso') { Check "$e stays with its program ($([Assoc]::Exe($e)))" ([Assoc]::Exe($e) -ne $fm) }

# ---- a newer version over it, then away
Check 'installs again over itself' ((Run $setup '/S') -eq 0)
Set-Location $env:TEMP
$null = Run "$home7\uninstall.exe" '/S'
foreach ($i in 1..60) { if (!(Test-Path $home7)) { break }; Start-Sleep 1 }
Check 'uninstalling removes the folder' (!(Test-Path $home7))
$left = @(Get-ChildItem $classes | Where-Object { $_.PSChildName -like 'r7z*' }) + @(Get-ChildItem "$classes\``*\shell", "$classes\Applications" -ErrorAction SilentlyContinue | Where-Object { $_.PSChildName -like 'r7z*' })
Check "uninstalling takes the file types back ($($left.Count) left)" ($left.Count -eq 0 -and [Assoc]::Exe('.uha') -eq '')
if ($bad) { Write-Host "$bad checks failed"; exit 1 }
Write-Host 'All checks passed'
