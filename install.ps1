$ErrorActionPreference = "Stop"

$repo = "noname-tools/noname"
$dir = if ($env:NONAME_INSTALL_DIR) { $env:NONAME_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "noname\bin" }
$arch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "aarch64" } else { "x86_64" }
$target = "$arch-pc-windows-msvc"
$base = "https://github.com/$repo/releases/latest/download"
$file = "noname-$target.zip"
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("noname-" + [guid]::NewGuid())

New-Item -ItemType Directory -Force $tmp | Out-Null
Write-Host "downloading noname for $target"
Invoke-WebRequest -UseBasicParsing "$base/$file" -OutFile (Join-Path $tmp "noname.zip")
Invoke-WebRequest -UseBasicParsing "$base/SHA256SUMS" -OutFile (Join-Path $tmp "SHA256SUMS")

$line = Get-Content (Join-Path $tmp "SHA256SUMS") | Where-Object { ($_ -split "\s+")[1] -in @($file, "*$file") } | Select-Object -First 1
$want = if ($line) { ($line -split "\s+")[0].ToLower() } else { "" }
$got = (Get-FileHash (Join-Path $tmp "noname.zip") -Algorithm SHA256).Hash.ToLower()
if (-not $want -or $want -ne $got) {
    Remove-Item -Recurse -Force $tmp
    throw "checksum mismatch for $file (wanted '$want', got $got), not installing"
}

Expand-Archive (Join-Path $tmp "noname.zip") -DestinationPath $tmp -Force
New-Item -ItemType Directory -Force $dir | Out-Null
Copy-Item (Join-Path $tmp "noname.exe") (Join-Path $dir "noname.exe") -Force
Remove-Item -Recurse -Force $tmp
Write-Host "installed to $dir\noname.exe"

# read and written unexpanded: [Environment] would turn entries such as %USERPROFILE%\bin into fixed text
$key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey("Environment")
$path = $key.GetValue("Path", "", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
if (-not ($path -split ";" | Where-Object { [Environment]::ExpandEnvironmentVariables($_) -eq $dir })) {
    $new = if ($path) { "$($path.TrimEnd(';'));$dir" } else { $dir }
    $key.SetValue("Path", $new, [Microsoft.Win32.RegistryValueKind]::ExpandString)
    # setting and removing a variable tells running programs that the environment changed
    [Environment]::SetEnvironmentVariable("noname_install", "1", "User")
    [Environment]::SetEnvironmentVariable("noname_install", $null, "User")
    Write-Host "added $dir to your PATH, open a new terminal to use noname"
}
$key.Close()

if (-not (Get-Command claude -ErrorAction SilentlyContinue)) {
    Write-Host "noname needs Claude Code: https://claude.com/claude-code"
}
