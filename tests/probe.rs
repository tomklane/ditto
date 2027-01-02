#[cfg(windows)]
#[test]
fn probe() {
    let s = r##"
$ErrorActionPreference='Continue'
$v="$env:TEMP\probe.vhd"
"create vdisk file=`"$v`" maximum=900 type=expandable`nselect vdisk file=`"$v`"`nattach vdisk`nconvert gpt`ncreate partition primary`nformat fs=exfat quick label=PROBE`nassign letter=P`n" | Out-File -Encoding ascii "$env:TEMP\d.txt"
diskpart /s "$env:TEMP\d.txt" | Out-Null
function Chk($t,$a){ $o = ("Y" | & chkdsk.exe P: @a 2>&1 | Out-String) -replace "`r",""; $c=$LASTEXITCODE
 $o = ($o -split "`n" | ? { $_.Trim() -and $_ -notmatch 'percent' } | % { $_.Trim() }) -join ' / '
 "### $t => exit $c :: $o" }
function Found(){ (Get-ChildItem P:\ -Recurse -Force -EA SilentlyContinue | % { "$($_.FullName) $($_.Length)" }) -join ' ; ' }
Set-Content P:\a.txt ('x'*5000000)
New-Item -ItemType Directory P:\empty | Out-Null
Chk 'healthy' @()
$f=[IO.File]::Open('P:\open1.bin','Create','ReadWrite','ReadWrite'); $b=New-Object byte[] 3000000; $f.Write($b,0,$b.Length)
Chk 'open, not flushed' @()
$f.Flush($true)
Chk 'open, flushed' @()
$f.SetLength(20000000)
Chk 'open, made longer' @()
$g=New-Object IO.FileStream('P:\open2.bin',[IO.FileMode]::Create,[Security.AccessControl.FileSystemRights]::FullControl,[IO.FileShare]::ReadWrite,4096,[IO.FileOptions]::None)
Chk 'plus an empty open file' @()
$f.Close(); $g.Close()
Chk 'closed' @()
# deleted while open
$h=New-Object IO.FileStream('P:\gone.bin',[IO.FileMode]::Create,[IO.FileAccess]::ReadWrite,([IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete),4096,[IO.FileOptions]::None)
$h.Write($b,0,$b.Length); $h.Flush($true); Remove-Item P:\gone.bin
Chk 'deleted while open' @()
Chk 'repair while it is open' @('/f','/x')
Found
Chk 'check after' @()
try{$h.Close()}catch{}
Chk 'check after closing' @()
Chk 'repair again' @('/f','/x')
Found
Chk 'repair a third time' @('/f','/x')
$h=New-Object IO.FileStream('P:\gone2.bin',[IO.FileMode]::Create,[IO.FileAccess]::ReadWrite,([IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete),4096,[IO.FileOptions]::None)
$h.Write($b,0,1000); $h.Flush($true)
Chk 'small open' @()
Chk 'repair with small open' @('/f','/x')
Found
try{$h.Close()}catch{}
Chk 'after that' @()
Chk 'scan' @('/scan')
"empty folder: " + [IO.Directory]::GetFileSystemEntries('P:\empty').Length
"select vdisk file=`"$v`"`ndetach vdisk`n" | Out-File -Encoding ascii "$env:TEMP\d.txt"
diskpart /s "$env:TEMP\d.txt" | Out-Null
"##;
    let p = std::env::temp_dir().join("probe.ps1");
    std::fs::write(&p, s).unwrap();
    let o = std::process::Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(p)
        .output()
        .unwrap();
    println!("{}", String::from_utf8_lossy(&o.stdout));
    println!("{}", String::from_utf8_lossy(&o.stderr));
}
