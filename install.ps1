& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    $dir = Join-Path $env:LOCALAPPDATA 'Programs\nt2json'
    $exe = Join-Path $dir 'nt2json.exe'
    New-Item -ItemType Directory -Force $dir | Out-Null
    Invoke-WebRequest 'https://github.com/tervay/nt2json/releases/latest/download/nt2json-windows-x86_64.exe' -OutFile $exe -UseBasicParsing
    Write-Host "installed nt2json to $exe"
    $path = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (($path -split ';') -notcontains $dir) {
        [Environment]::SetEnvironmentVariable('Path', "$path;$dir".TrimStart(';'), 'User')
        $env:Path += ";$dir"
        Write-Host "added $dir to your PATH; open a new terminal to use it"
    }
}
