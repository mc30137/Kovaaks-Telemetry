# Run without Cargo: powershell -NoProfile -File .\scripts\test_release_privacy.ps1
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'release_privacy.ps1')

$flags = (New-ReleaseRustFlags -BaseFlags @('-C', 'debuginfo=0') -RepoRoot 'D:\Project Workspace\telemetry' -CargoHome 'C:\Users\ExampleUser\.cargo' -UserHome 'C:\Users\ExampleUser') -split [char]31
if ($flags[0] -ne '-C' -or $flags[1] -ne 'debuginfo=0') { throw 'Caller flags were lost.' }
if ($flags -cnotcontains 'D:\Project Workspace\telemetry=/build/kovaaks-telemetry' -or
    $flags -cnotcontains 'c:/Users/ExampleUser/.cargo=/build/cargo') { throw 'A remap variant is missing.' }
if ([array]::IndexOf($flags, 'C:/Users/ExampleUser=/build/profile') -ge
    [array]::IndexOf($flags, 'C:/Users/ExampleUser/.cargo=/build/cargo')) { throw 'Remap priority is wrong.' }

$temp = [IO.Path]::GetTempFileName()
try {
    $fixtures = @(
        @{ Text = 'C:\Users\ExampleUser\.cargo\registry\src'; Encoding = [Text.Encoding]::ASCII },
        @{ Text = 'c:/users/ExampleUser/.cargo/registry/src'; Encoding = [Text.Encoding]::Unicode },
        @{ Text = 'D:\Project Workspace\telemetry\src\main.rs'; Encoding = [Text.Encoding]::BigEndianUnicode }
    )
    foreach ($fixture in $fixtures) {
        [IO.File]::WriteAllBytes($temp, $fixture.Encoding.GetBytes($fixture.Text))
        $blocked = $false
        try { Assert-ReleasePrivacy -Files @($temp) -LocalRoots @('D:\Project Workspace\telemetry') }
        catch {
            if ($_.Exception.Message -notlike 'Release privacy check failed:*') { throw }
            if ($_.Exception.Message.Contains($fixture.Text)) { throw 'The error printed the private path.' }
            $blocked = $true
        }
        if (-not $blocked) { throw 'Private path was not blocked.' }
    }
    [IO.File]::WriteAllText($temp, '/build/profile/.rustup/src /build/cargo/registry/src %USERPROFILE%\.cargo')
    Assert-ReleasePrivacy -Files @($temp) -LocalRoots @('D:\Project Workspace\telemetry')
} finally {
    Remove-Item -LiteralPath $temp -Force
}
Write-Host 'Release privacy tests passed.'
